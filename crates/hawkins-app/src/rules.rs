//! Audit rules view: the user decides what the audit looks for.
//!
//! A rule is any AWS resource type, the regions to look in, and conditions on the resource's
//! properties. Rules are saved to disk as soon as they change, and the Audit view re-runs.
//! Nothing here calls AWS except the optional helpers: the resource type list and a type's
//! property list, both read from the CloudFormation registry with the first picked profile.

use std::collections::BTreeSet;

use dioxus::prelude::*;
use hawkins_aws::{Session, fetch_resource_schema, fetch_resource_types};
use hawkins_core::{
    AuditConfig, AuditRule, ConditionDraft, Date, MatchMode, Operator, ProfileName, RegionScope, ResourceSchema,
    ResourceType, RuleDraft, RuleId, ValueKind, example_rules,
};

use crate::AppState;
use crate::rules_store;
use crate::shared::{Loading, Problem, ProblemView};
use crate::ui::alert::{Alert, AlertDescription, AlertTitle, AlertVariant};
use crate::ui::badge::{Badge, BadgeVariant};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::ui::card::{Card, CardAction, CardContent, CardDescription, CardFooter, CardHeader, CardTitle};
use crate::ui::empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle};
use crate::ui::input::Input;
use crate::ui::label::Label;
use crate::ui::select::{Select, SelectContent, SelectGroup, SelectOption, SelectTrigger, SelectValue};
use crate::ui::separator::Separator;
use crate::ui::switch::Switch;
use crate::ui::textarea::Textarea;

/// Common regions offered as suggestions. Any valid region code can be typed.
const REGION_HINTS: [&str; 17] = [
    "us-east-1",
    "us-east-2",
    "us-west-1",
    "us-west-2",
    "ca-central-1",
    "eu-west-1",
    "eu-west-2",
    "eu-west-3",
    "eu-central-1",
    "eu-north-1",
    "ap-south-1",
    "ap-northeast-1",
    "ap-northeast-2",
    "ap-southeast-1",
    "ap-southeast-2",
    "sa-east-1",
    "me-central-1",
];
const MATCH_ALL: &str = "All conditions pass";
const MATCH_ANY: &str = "Any condition passes";

/// One condition row in the editor. `id` keeps the row's identity while others are removed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    id: u64,
    path: String,
    op: Operator,
    value: String,
}

/// The rule being edited, as plain text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Editing {
    /// The saved rule this replaces, or `None` for a new rule.
    original: Option<RuleId>,
    name: String,
    note: String,
    enabled: bool,
    resource_type: String,
    regions: String,
    match_mode: MatchMode,
    rows: Vec<Row>,
    show: String,
    full_details: bool,
    list_filter: String,
    next_row: u64,
}

impl Editing {
    fn new_rule() -> Self {
        Self::from_draft(None, &RuleDraft {
            name: "New rule".to_owned(),
            enabled: true,
            match_mode: MatchMode::All.slug().to_owned(),
            full_details: true,
            ..RuleDraft::default()
        })
    }

    fn from_draft(original: Option<RuleId>, draft: &RuleDraft) -> Self {
        let rows: Vec<Row> = draft
            .conditions
            .iter()
            .zip(0_u64..)
            .map(|(c, id)| Row {
                id,
                path: c.path.clone(),
                op: Operator::from_slug(&c.op).unwrap_or(Operator::Equals),
                value: c.value.clone(),
            })
            .collect();
        let next_row = u64::try_from(rows.len()).unwrap_or(u64::MAX);
        Self {
            original,
            name: draft.name.clone(),
            note: draft.note.clone(),
            enabled: draft.enabled,
            resource_type: draft.resource_type.clone(),
            regions: draft.regions.join(", "),
            match_mode: MatchMode::from_slug(&draft.match_mode).unwrap_or_default(),
            rows,
            show: draft.show.join(", "),
            full_details: draft.full_details,
            list_filter: draft.list_filter.clone(),
            next_row,
        }
    }

    fn add_row(&mut self, path: &str) {
        self.rows.push(Row { id: self.next_row, path: path.to_owned(), op: Operator::Exists, value: String::new() });
        self.next_row = self.next_row.saturating_add(1);
    }

    /// The editor's text as a draft. `id` is filled in by [`Self::to_rule`].
    fn to_draft(&self, id: &RuleId) -> RuleDraft {
        RuleDraft {
            id: id.as_str().to_owned(),
            name: self.name.clone(),
            note: self.note.clone(),
            enabled: self.enabled,
            resource_type: self.resource_type.trim().to_owned(),
            regions: split_list(&self.regions),
            match_mode: self.match_mode.slug().to_owned(),
            conditions: self
                .rows
                .iter()
                .map(|r| ConditionDraft { path: r.path.clone(), op: r.op.slug().to_owned(), value: r.value.clone() })
                .collect(),
            show: split_list(&self.show),
            full_details: self.full_details,
            list_filter: self.list_filter.clone(),
        }
    }

    /// Checks the editor's text and builds the rule. New rules get an ID from their name.
    fn to_rule(&self, config: &AuditConfig) -> Result<AuditRule, String> {
        let id = match &self.original {
            Some(id) => id.clone(),
            None => RuleId::from_name(&self.name, &config.ids()),
        };
        AuditRule::new(&self.to_draft(&id)).map_err(|e| e.to_string())
    }
}

/// Splits comma- or newline-separated text into trimmed, non-empty parts.
fn split_list(text: &str) -> Vec<String> {
    text.split([',', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

/// Saves the new rules to disk, then makes them current. On a write error nothing changes.
fn commit(mut state: AppState, config: AuditConfig) -> Result<(), String> {
    rules_store::save(&config).map_err(|e| rules_store::describe(&e))?;
    state.audit_config.set(config);
    state.config_problem.set(None);
    Ok(())
}

/// One-line summary of a rule's conditions.
fn summary(rule: &AuditRule) -> String {
    if rule.conditions().is_empty() {
        return "every resource of this type".to_owned();
    }
    let join = match rule.match_mode() {
        MatchMode::Any => " or ",
        _ => " and ",
    };
    rule.conditions()
        .iter()
        .map(|c| {
            if c.value_text().is_empty() {
                format!("{} {}", c.path(), c.op())
            } else {
                format!("{} {} {}", c.path(), c.op(), c.value_text())
            }
        })
        .collect::<Vec<_>>()
        .join(join)
}

fn regions_text(rule: &AuditRule) -> String {
    match rule.regions() {
        RegionScope::Only(set) => set.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "),
        _ => "every enabled region".to_owned(),
    }
}

#[component]
pub(crate) fn RulesView(picked: Vec<ProfileName>) -> Element {
    let state = use_context::<AppState>();
    let mut editing = use_signal(|| None::<Editing>);
    let mut status = use_signal(|| None::<Result<String, String>>);
    let config = state.audit_config.read().clone();
    let helper_profile = picked.first().cloned();

    let mut apply = move |next: Result<AuditConfig, String>, done: &str| {
        let result = next.and_then(|c| commit(state, c));
        status.set(Some(result.map(|()| done.to_owned())));
    };

    let add_examples = {
        let config = config.clone();
        move || {
            let taken = config.ids();
            let mut next = config.clone();
            let mut added = 0_usize;
            for draft in example_rules() {
                let Ok(rule) = AuditRule::new(&draft) else { continue };
                if taken.contains(rule.id()) {
                    continue;
                }
                match next.with_rule(None, rule) {
                    Ok(c) => {
                        next = c;
                        added += 1;
                    }
                    Err(e) => {
                        status.set(Some(Err(e.to_string())));
                        return;
                    }
                }
            }
            apply(Ok(next), &format!("Added {added} example rules. Edit or delete any of them."));
        }
    };

    rsx! {
        div { class: "flex flex-col gap-4",
            if let Some(problem) = (state.config_problem)() {
                BadFile { problem }
            }
            Card {
                CardHeader { class: "flex flex-row items-center justify-between gap-3",
                    div {
                        CardTitle { class: "text-base", "Your rules" }
                        CardDescription {
                            "{config.enabled().count()} of {config.rules().len()} on. Changes save right away and the Audit view re-runs."
                        }
                    }
                    CardAction { class: "flex gap-2",
                        Button { variant: ButtonVariant::Outline, size: ButtonSize::Sm, onclick: {
                            let mut add = add_examples.clone();
                            move |_| add()
                        }, "Add examples" }
                        Button {
                            size: ButtonSize::Sm,
                            onclick: move |_| {
                                editing.set(Some(Editing::new_rule()));
                                status.set(None);
                            },
                            "New rule"
                        }
                    }
                }
                CardContent { class: "flex flex-col gap-1",
                    match status() {
                        None => rsx! {},
                        Some(Ok(text)) => rsx! { p { class: "pb-2 text-xs text-success", "{text}" } },
                        Some(Err(text)) => rsx! { p { class: "pb-2 text-xs text-destructive selectable", "{text}" } },
                    }
                    if config.rules().is_empty() {
                        Empty {
                            EmptyHeader {
                                EmptyTitle { "No rules yet" }
                                EmptyDescription {
                                    "A rule picks an AWS resource type, such as AWS::EC2::Volume, and the property "
                                    "values that count as waste. Start with New rule, or add the examples and change them."
                                }
                            }
                            EmptyContent {
                                Button {
                                    variant: ButtonVariant::Outline,
                                    onclick: {
                                        let mut add = add_examples.clone();
                                        move |_| add()
                                    },
                                    "Add examples"
                                }
                            }
                        }
                    }
                    for (index, rule) in config.rules().iter().enumerate() {
                        RuleRow {
                            key: "{rule.id()}",
                            rule: rule.clone(),
                            first: index == 0,
                            last: index + 1 == config.rules().len(),
                            on_edit: move |rule: AuditRule| {
                                editing.set(Some(Editing::from_draft(Some(rule.id().clone()), &rule.to_draft())));
                                status.set(None);
                            },
                            on_copy: move |rule: AuditRule| {
                                let mut copy = Editing::from_draft(None, &rule.to_draft());
                                copy.name = format!("{} (copy)", copy.name);
                                editing.set(Some(copy));
                                status.set(None);
                            },
                            on_change: move |(next, done): (AuditConfig, String)| apply(Ok(next), &done),
                        }
                    }
                }
            }
            if let Some(current) = editing() {
                RuleEditor {
                    key: "{current.original.as_ref().map_or(\"new\", RuleId::as_str)}",
                    start: current,
                    profile: helper_profile,
                    on_cancel: move |()| editing.set(None),
                    on_saved: move |name: String| {
                        editing.set(None);
                        status.set(Some(Ok(format!("Saved {name}."))));
                    },
                }
            }
        }
    }
}

/// Shown when the rule file could not be read.
#[component]
fn BadFile(problem: String) -> Element {
    let mut state = use_context::<AppState>();
    let mut result = use_signal(|| None::<String>);
    rsx! {
        Alert { variant: AlertVariant::Destructive,
            AlertTitle { "Your saved rules could not be read" }
            AlertDescription { class: "flex flex-col gap-2",
                p { class: "selectable break-words", "{problem}" }
                p { "Until this is fixed, no rules run. Hawkins will not overwrite the file on its own." }
                div {
                    Button {
                        variant: ButtonVariant::Outline,
                        size: ButtonSize::Sm,
                        onclick: move |_| match rules_store::set_aside() {
                            Ok(path) => {
                                state.config_problem.set(None);
                                state.audit_config.set(AuditConfig::default());
                                result.set(Some(format!("Moved to {}", path.display())));
                            }
                            Err(e) => result.set(Some(rules_store::describe(&e))),
                        },
                        "Keep the file as a backup and start fresh"
                    }
                }
                if let Some(text) = result() {
                    p { class: "text-xs selectable", "{text}" }
                }
            }
        }
    }
}

#[component]
fn RuleRow(
    rule: AuditRule,
    first: bool,
    last: bool,
    on_edit: EventHandler<AuditRule>,
    on_copy: EventHandler<AuditRule>,
    on_change: EventHandler<(AuditConfig, String)>,
) -> Element {
    let state = use_context::<AppState>();
    let id = rule.id().clone();
    let config = state.audit_config.read().clone();
    let (toggle_rule, edit_rule, copy_rule) = (rule.clone(), rule.clone(), rule.clone());
    let (toggle_cfg, up_cfg, down_cfg, del_cfg) = (config.clone(), config.clone(), config.clone(), config);
    let (up_id, down_id, del_id) = (id.clone(), id.clone(), id.clone());
    let mut confirm_delete = use_signal(|| false);

    rsx! {
        div { class: "flex items-start gap-3 rounded-lg px-2 py-2.5 hover:bg-accent",
            Switch {
                class: "mt-0.5",
                checked: rule.is_enabled(),
                aria_label: "Run {rule.name()}",
                on_change: move |on: bool| {
                    if let Ok(next) = toggle_cfg.with_rule(Some(toggle_rule.id()), toggle_rule.with_enabled(on)) {
                        let word = if on { "on" } else { "off" };
                        on_change.call((next, format!("{} is {word}.", toggle_rule.name())));
                    }
                },
            }
            div { class: "flex min-w-0 flex-1 flex-col gap-1",
                div { class: "flex flex-wrap items-center gap-2",
                    span { class: if rule.is_enabled() { "font-medium" } else { "font-medium text-muted-foreground" }, "{rule.name()}" }
                    Badge { variant: BadgeVariant::Outline, class: "font-mono", "{rule.resource_type()}" }
                    Badge { variant: BadgeVariant::Muted, "{regions_text(&rule)}" }
                    if rule.full_details() {
                        Badge { variant: BadgeVariant::Muted, "full read" }
                    }
                }
                p { class: "truncate font-mono text-xs text-muted-foreground", title: "{summary(&rule)}", "{summary(&rule)}" }
                if !rule.note().is_empty() {
                    p { class: "text-xs text-muted-foreground", "{rule.note()}" }
                }
            }
            div { class: "flex shrink-0 items-center gap-1",
                Button {
                    variant: ButtonVariant::Ghost,
                    size: ButtonSize::IconSm,
                    disabled: first,
                    title: "Move up",
                    onclick: move |_| on_change.call((up_cfg.moved(&up_id, true), "Moved.".to_owned())),
                    "↑"
                }
                Button {
                    variant: ButtonVariant::Ghost,
                    size: ButtonSize::IconSm,
                    disabled: last,
                    title: "Move down",
                    onclick: move |_| on_change.call((down_cfg.moved(&down_id, false), "Moved.".to_owned())),
                    "↓"
                }
                Button { variant: ButtonVariant::Ghost, size: ButtonSize::Sm, onclick: move |_| on_edit.call(edit_rule.clone()), "Edit" }
                Button { variant: ButtonVariant::Ghost, size: ButtonSize::Sm, onclick: move |_| on_copy.call(copy_rule.clone()), "Copy" }
                if confirm_delete() {
                    Button {
                        variant: ButtonVariant::Destructive,
                        size: ButtonSize::Sm,
                        onclick: move |_| on_change.call((del_cfg.without(&del_id), "Rule deleted.".to_owned())),
                        "Delete for good"
                    }
                    Button { variant: ButtonVariant::Ghost, size: ButtonSize::Sm, onclick: move |_| confirm_delete.set(false), "Keep" }
                } else {
                    Button { variant: ButtonVariant::Ghost, size: ButtonSize::Sm, class: "text-destructive", onclick: move |_| confirm_delete.set(true), "Delete" }
                }
            }
        }
    }
}

async fn load_types(profile: Option<ProfileName>) -> Result<Vec<ResourceType>, Problem> {
    let Some(profile) = profile else { return Ok(Vec::new()) };
    let session = Session::connect(profile).await?;
    Ok(fetch_resource_types(&session).await?)
}

async fn load_schema(profile: Option<ProfileName>, wanted: Option<String>) -> Option<Result<ResourceSchema, Problem>> {
    let wanted = wanted?;
    let Some(profile) = profile else {
        return Some(Err(Problem::input("Pick a profile on the left to read resource types from AWS.")));
    };
    let resource_type = match ResourceType::new(wanted.trim()) {
        Ok(t) => t,
        Err(e) => return Some(Err(Problem::input(e.to_string()))),
    };
    let result = async {
        let session = Session::connect(profile).await?;
        Ok(fetch_resource_schema(&session, &resource_type).await?)
    };
    Some(result.await)
}

#[component]
fn RuleEditor(
    start: Editing,
    profile: Option<ProfileName>,
    on_cancel: EventHandler<()>,
    on_saved: EventHandler<String>,
) -> Element {
    let state = use_context::<AppState>();
    let mut form = use_signal(|| start.clone());
    let mut error = use_signal(|| None::<String>);
    // The type whose properties are shown. Set by the button, not on every key press.
    let mut schema_for = use_signal(|| None::<String>);
    let mut sample = use_signal(String::new);

    let types_profile = profile.clone();
    let types = use_resource(use_reactive!(|(types_profile)| load_types(types_profile)));
    let wanted = schema_for();
    let asked = wanted.is_some();
    let schema_profile = profile.clone();
    let schema = use_resource(use_reactive!(|(schema_profile, wanted)| load_schema(schema_profile, wanted)));

    let save = move |_| {
        let config = state.audit_config.read().clone();
        let current = form.read().clone();
        let result = current.to_rule(&config).and_then(|rule| {
            let name = rule.name().to_owned();
            config.with_rule(current.original.as_ref(), rule).map_err(|e| e.to_string()).map(|c| (c, name))
        });
        match result.and_then(|(c, name)| commit(state, c).map(|()| name)) {
            Ok(name) => on_saved.call(name),
            Err(e) => error.set(Some(e)),
        }
    };

    let type_names: Vec<String> = match &*types.read() {
        Some(Ok(list)) => list.iter().map(ToString::to_string).collect(),
        _ => Vec::new(),
    };
    let types_note = match &*types.read() {
        None if profile.is_some() => "Loading the AWS resource type list…".to_owned(),
        Some(Ok(list)) if !list.is_empty() => format!("{} types available. Start typing to see them.", list.len()),
        Some(Err(p)) => format!("Could not load the type list ({}). You can still type any type name.", p.message),
        _ => "Pick a profile on the left to get type suggestions, or type any type name.".to_owned(),
    };
    let current = form();
    let title = if current.original.is_some() { "Edit rule" } else { "New rule" };
    let property_names: Vec<String> = match &*schema.read() {
        Some(Some(Ok(s))) => s.properties().iter().map(|p| p.name().to_owned()).collect(),
        _ => Vec::new(),
    };

    rsx! {
        Card {
            CardHeader {
                CardTitle { class: "text-base", "{title}" }
                CardDescription { "Every resource of the type, in the chosen regions, that passes the conditions is a finding." }
            }
            CardContent { class: "flex flex-col gap-5",
                div { class: "grid grid-cols-1 gap-4 md:grid-cols-2",
                    Field { label: "Name",
                        Input { value: "{current.name}", oninput: move |e: FormEvent| form.write().name = e.value() }
                    }
                    Field { label: "Resource type", hint: "{types_note}",
                        div { class: "flex gap-2",
                            Input {
                                class: "font-mono",
                                list: "resource-types",
                                placeholder: "AWS::EC2::Volume",
                                value: "{current.resource_type}",
                                oninput: move |e: FormEvent| form.write().resource_type = e.value(),
                            }
                            Button {
                                variant: ButtonVariant::Outline,
                                onclick: move |_| schema_for.set(Some(form.read().resource_type.clone())),
                                "Show properties"
                            }
                        }
                    }
                    Field { label: "Regions", hint: "Comma separated, such as us-east-1, eu-west-1. Empty means every enabled region.",
                        Input {
                            class: "font-mono",
                            list: "region-hints",
                            placeholder: "every enabled region",
                            value: "{current.regions}",
                            oninput: move |e: FormEvent| form.write().regions = e.value(),
                        }
                    }
                    Field { label: "Match",
                        Select {
                            class: "w-full",
                            default_value: if current.match_mode == MatchMode::Any { MATCH_ANY } else { MATCH_ALL },
                            on_change: move |v: Option<String>| {
                                form.write().match_mode = if v.as_deref() == Some(MATCH_ANY) { MatchMode::Any } else { MatchMode::All };
                            },
                            SelectTrigger { class: "w-full", SelectValue {} }
                            SelectContent { class: "w-full",
                                SelectGroup {
                                    SelectOption { value: MATCH_ALL, "{MATCH_ALL}" }
                                    SelectOption { value: MATCH_ANY, "{MATCH_ANY}" }
                                }
                            }
                        }
                    }
                }

                SchemaPanel {
                    schema: schema.read().clone().flatten(),
                    loading: asked && schema.read().is_none(),
                    on_pick: move |name: String| form.write().add_row(&name),
                }

                div { class: "flex flex-col gap-2",
                    div { class: "flex items-center justify-between",
                        Label { "Conditions" }
                        Button { variant: ButtonVariant::Outline, size: ButtonSize::Sm, onclick: move |_| form.write().add_row(""), "Add condition" }
                    }
                    if current.rows.is_empty() {
                        p { class: "text-xs text-muted-foreground", "No conditions: every resource of this type is a finding." }
                    }
                    for row in current.rows.iter().cloned() {
                        ConditionRow {
                            key: "{row.id}",
                            row: row.clone(),
                            on_change: move |next: Row| {
                                if let Some(slot) = form.write().rows.iter_mut().find(|r| r.id == next.id) {
                                    *slot = next;
                                }
                            },
                            on_remove: move |id: u64| form.write().rows.retain(|r| r.id != id),
                        }
                    }
                    p { class: "text-xs text-muted-foreground",
                        "Paths: Field, Field.Inner, List[0], List[*], Tags[Key=Owner].Value. "
                        "\"Does not …\" and \"is missing\" checks also pass when the property is absent."
                    }
                }

                div { class: "grid grid-cols-1 gap-4 md:grid-cols-2",
                    Field { label: "Show with each finding", hint: "Property paths, comma separated.",
                        Input {
                            class: "font-mono",
                            list: "property-names",
                            placeholder: "Size, Tags[Key=Name].Value",
                            value: "{current.show}",
                            oninput: move |e: FormEvent| form.write().show = e.value(),
                        }
                    }
                    Field { label: "Note", hint: "Why this is waste, or what to do about it.",
                        Input { value: "{current.note}", oninput: move |e: FormEvent| form.write().note = e.value() }
                    }
                    div { class: "flex items-start gap-3",
                        Switch {
                            checked: current.full_details,
                            aria_label: "Read each resource in full",
                            on_change: move |on: bool| form.write().full_details = on,
                        }
                        div {
                            Label { "Read each resource in full" }
                            p { class: "text-xs text-muted-foreground",
                                "Many types list only a few properties. This reads every property, one extra call per resource. "
                                "Turn it off only if your conditions use properties the list already has."
                            }
                        }
                    }
                    div { class: "flex items-start gap-3",
                        Switch {
                            checked: current.enabled,
                            aria_label: "Rule is on",
                            on_change: move |on: bool| form.write().enabled = on,
                        }
                        div {
                            Label { "Rule is on" }
                            p { class: "text-xs text-muted-foreground", "Off rules are kept but do not run." }
                        }
                    }
                }
                Field {
                    label: "List filter (advanced)",
                    hint: "JSON object for types that need a parent to be listed, such as {{\"ClusterName\": \"prod\"}} for AWS::EKS::Nodegroup. Usually empty.",
                    Textarea {
                        class: "font-mono",
                        rows: 2,
                        value: "{current.list_filter}",
                        oninput: move |e: FormEvent| form.write().list_filter = e.value(),
                    }
                }

                Separator {}
                TryIt { form: current.clone(), sample: sample(), on_sample: move |text: String| sample.set(text) }

                if let Some(e) = error() {
                    Alert { variant: AlertVariant::Destructive,
                        AlertTitle { "The rule was not saved" }
                        AlertDescription { p { class: "selectable", "{e}" } }
                    }
                }
            }
            CardFooter { class: "justify-end gap-2",
                Button { variant: ButtonVariant::Ghost, onclick: move |_| on_cancel.call(()), "Cancel" }
                Button { onclick: save, "Save rule" }
            }
        }
        datalist { id: "resource-types",
            for name in type_names {
                option { value: "{name}" }
            }
        }
        datalist { id: "region-hints",
            for region in REGION_HINTS {
                option { value: "{region}" }
            }
        }
        datalist { id: "property-names",
            for name in property_names {
                option { value: "{name}" }
            }
        }
    }
}

/// A label, a control, and an optional hint below it.
#[component]
fn Field(label: String, #[props(into, optional)] hint: Option<String>, children: Element) -> Element {
    rsx! {
        div { class: "flex flex-col gap-1.5",
            Label { "{label}" }
            {children}
            if let Some(hint) = hint {
                p { class: "text-xs text-muted-foreground", "{hint}" }
            }
        }
    }
}

#[component]
fn ConditionRow(row: Row, on_change: EventHandler<Row>, on_remove: EventHandler<u64>) -> Element {
    let kind = row.op.value_kind();
    let placeholder = match kind {
        ValueKind::List => "a, b, c",
        ValueKind::Number => "100",
        ValueKind::Days => "90",
        ValueKind::None => "no value needed",
        _ => "gp2",
    };
    let (for_path, for_op, for_value) = (row.clone(), row.clone(), row.clone());
    let id = row.id;
    rsx! {
        div { class: "grid grid-cols-[minmax(0,1.3fr)_minmax(0,1fr)_minmax(0,1fr)_auto] items-center gap-2",
            Input {
                class: "font-mono",
                list: "property-names",
                placeholder: "VolumeType",
                value: "{row.path}",
                oninput: move |e: FormEvent| on_change.call(Row { path: e.value(), ..for_path.clone() }),
            }
            Select {
                class: "w-full",
                default_value: row.op.label(),
                on_change: move |v: Option<String>| {
                    let op = v.and_then(|label| Operator::ALL.into_iter().find(|o| o.label() == label)).unwrap_or(for_op.op);
                    let value = if op.value_kind() == ValueKind::None { String::new() } else { for_op.value.clone() };
                    on_change.call(Row { op, value, ..for_op.clone() });
                },
                SelectTrigger { class: "w-full", SelectValue {} }
                SelectContent { class: "w-56",
                    SelectGroup {
                        for op in Operator::ALL {
                            SelectOption { key: "{op.slug()}", value: op.label(), "{op.label()}" }
                        }
                    }
                }
            }
            Input {
                class: "font-mono",
                placeholder,
                disabled: kind == ValueKind::None,
                value: "{row.value}",
                oninput: move |e: FormEvent| on_change.call(Row { value: e.value(), ..for_value.clone() }),
            }
            Button { variant: ButtonVariant::Ghost, size: ButtonSize::IconSm, title: "Remove condition", onclick: move |_| on_remove.call(id), "×" }
        }
    }
}

/// The resource type's properties, from its CloudFormation schema. Click one to add it.
#[component]
fn SchemaPanel(schema: Option<Result<ResourceSchema, Problem>>, loading: bool, on_pick: EventHandler<String>) -> Element {
    if loading {
        return rsx! { Loading { text: "Reading the type's properties…" } };
    }
    match schema {
        None => rsx! {},
        Some(Err(problem)) => rsx! { ProblemView { problem } },
        Some(Ok(schema)) => {
            let shown: BTreeSet<&str> = schema.properties().iter().map(hawkins_core::PropertyInfo::name).collect();
            rsx! {
                div { class: "flex flex-col gap-2 rounded-lg border bg-muted p-3",
                    div { class: "flex flex-wrap items-center gap-2",
                        span { class: "text-xs font-medium", "{schema.resource_type()} has {shown.len()} properties. Click one to add a condition." }
                        if !schema.can_list() {
                            Badge { variant: BadgeVariant::Destructive, "This type cannot be listed, so a rule on it finds nothing" }
                        }
                        if !schema.list_inputs().is_empty() {
                            Badge { variant: BadgeVariant::Warning, "Needs a list filter with: {schema.list_inputs().join(\", \")}" }
                        }
                    }
                    div { class: "flex max-h-48 flex-wrap gap-1.5 overflow-y-auto",
                        for prop in schema.properties().iter().cloned() {
                            button {
                                key: "{prop.name()}",
                                r#type: "button",
                                class: "rounded-md border bg-secondary px-2 py-0.5 font-mono text-xs hover:bg-accent",
                                title: if prop.description().is_empty() { prop.kind().to_owned() } else { format!("{}: {}", prop.kind(), prop.description()) },
                                onclick: move |_| on_pick.call(prop.name().to_owned()),
                                "{prop.name()}"
                                if prop.is_read_only() { span { class: "ml-1 text-muted-foreground", "ro" } }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Tests the rule on pasted resource JSON, with no AWS call.
#[component]
fn TryIt(form: Editing, sample: String, on_sample: EventHandler<String>) -> Element {
    let outcome: Option<Result<(bool, String), String>> = if sample.trim().is_empty() {
        None
    } else {
        let id = RuleId::from_name(&form.name, &BTreeSet::new());
        Some(
            AuditRule::new(&form.to_draft(&id))
                .map_err(|e| format!("The rule is not valid yet: {e}"))
                .and_then(|rule| {
                    let props: serde_json::Value =
                        serde_json::from_str(&sample).map_err(|e| format!("Not valid JSON: {e}"))?;
                    let today = Date::today_utc().map_err(|e| e.to_string())?;
                    Ok((rule.matches(&props, today), rule.describe(&props)))
                }),
        )
    };
    rsx! {
        div { class: "flex flex-col gap-2",
            Label { "Try it" }
            p { class: "text-xs text-muted-foreground",
                "Paste one resource's properties as JSON (for example from aws cloudcontrol get-resource) to see if the rule matches. Nothing is sent to AWS."
            }
            Textarea {
                class: "font-mono text-xs",
                rows: 4,
                placeholder: "{{\"VolumeType\": \"gp2\", \"Size\": 100}}",
                value: "{sample}",
                oninput: move |e: FormEvent| on_sample.call(e.value()),
            }
            match outcome {
                None => rsx! {},
                Some(Ok((true, detail))) => rsx! {
                    div { class: "flex items-center gap-2",
                        Badge { variant: BadgeVariant::Warning, "Match: this would be a finding" }
                        if !detail.is_empty() { span { class: "font-mono text-xs text-muted-foreground", "{detail}" } }
                    }
                },
                Some(Ok((false, _))) => rsx! { Badge { variant: BadgeVariant::Success, "No match" } },
                Some(Err(e)) => rsx! { p { class: "text-xs text-destructive", "{e}" } },
            }
        }
    }
}
