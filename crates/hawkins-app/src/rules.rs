//! Audit rules, as a resource list: the user decides what the audit looks for.
//!
//! Pages: the rule list (turn rules on or off, reorder, and act on the selected rule),
//! Create rule (blank or from a template), a rule's page (what it checks and what it last
//! found), and Edit rule. Leaving a form with changes asks first; deleting asks first.
//!
//! A rule is any AWS resource type, the regions to look in, and conditions on the resource's
//! properties. Nothing here calls AWS except the optional helpers: the resource type list and
//! a type's property list, both read from the CloudFormation registry with the first picked
//! profile.

use std::collections::BTreeSet;

use dioxus::prelude::*;
use hawkins_aws::{Session, fetch_resource_schema, fetch_resource_types};
use hawkins_core::{
    AuditConfig, AuditRule, ConditionDraft, Date, MatchMode, Operator, ProfileName, RegionScope, ResourceSchema,
    ResourceType, RuleDraft, RuleId, ValueKind, example_rules,
};

use crate::audit::AuditFilter;
use crate::feed::snapshot;
use crate::nav::{Crumbs, Page, PageHeader};
use crate::shared::{Choice, Container, Loading, Problem, ProblemView, TextLink};
use crate::store;
use crate::ui::alert::{Alert, AlertDescription, AlertTitle, AlertVariant};
use crate::ui::alert_dialog::{
    AlertDialog, AlertDialogAction, AlertDialogClose, AlertDialogContent, AlertDialogDescription, AlertDialogFooter,
    AlertDialogHeader, AlertDialogTitle,
};
use crate::ui::badge::{Badge, BadgeVariant};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::ui::card::{Card, CardContent};
use crate::ui::checkbox::Checkbox;
use crate::ui::collapsible::{Collapsible, CollapsibleContent, CollapsibleTrigger};
use crate::ui::empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle};
use crate::ui::input::Input;
use crate::ui::label::Label;
use crate::ui::select::{Select, SelectContent, SelectGroup, SelectOption, SelectTrigger, SelectValue};
use crate::ui::switch::Switch;
use crate::ui::table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow, TableWrapper};
use crate::ui::textarea::Textarea;
use crate::{AppState, Feeds};

/// Findings listed on a rule's page. "Open in Audit" shows all of them.
const RULE_PAGE_FINDINGS: usize = 20;
/// Template value meaning "start blank".
const BLANK: &str = "";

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
    store::save(store::RULES, &config).map_err(|e| store::describe(&e))?;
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

/// Findings per rule from the latest audit, summed over profiles. `None` if no audit ran.
fn last_counts(feeds: &Feeds) -> Option<std::collections::BTreeMap<RuleId, usize>> {
    let (batch, _) = snapshot(&feeds.audit);
    let batch = batch?;
    let mut counts = std::collections::BTreeMap::new();
    for (_, l) in batch.loaded() {
        for rule in l.value.rules_run() {
            counts.entry(rule.clone()).or_insert(0_usize);
        }
        for (rule, n) in l.value.count_by_rule() {
            *counts.entry(rule).or_insert(0) += n;
        }
    }
    Some(counts)
}

/// Saves the change, then shows `done` in the message bar, or why it failed.
fn apply(state: &AppState, next: Result<AuditConfig, String>, done: &str) -> bool {
    match next.and_then(|c| commit(*state, c)) {
        Ok(()) => {
            state.success(done);
            true
        }
        Err(e) => {
            state.error(format!("Not saved: {e}"));
            false
        }
    }
}

/// The rule list.
#[component]
pub(crate) fn RulesPage() -> Element {
    let state = use_context::<AppState>();
    let feeds = use_context::<Feeds>();
    let mut selected = use_signal(|| None::<RuleId>);
    let mut confirm_delete = use_signal(|| false);
    let config = state.audit_config.read().clone();
    let counts = last_counts(&feeds);
    // A selection of a rule that no longer exists means nothing is selected.
    let current = selected().filter(|id| config.get(id).is_some());
    let picked_rule = current.as_ref().and_then(|id| config.get(id)).cloned();
    let index = current.as_ref().and_then(|id| config.rules().iter().position(|r| r.id() == id));
    let last_index = config.rules().len().saturating_sub(1);

    let (up_cfg, down_cfg, del_cfg) = (config.clone(), config.clone(), config.clone());
    let (edit_id, copy_id, up_id, down_id, del_id) =
        (current.clone(), current.clone(), current.clone(), current.clone(), current.clone());

    rsx! {
        PageHeader {
            title: "Audit rules",
            description: "{config.enabled().count()} of {config.rules().len()} on. Hawkins checks only what these rules ask for.",
            actions: rsx! {
                Button {
                    variant: ButtonVariant::Ghost,
                    size: ButtonSize::IconSm,
                    disabled: index.is_none_or(|i| i == 0),
                    title: "Move up",
                    onclick: move |_| {
                        if let Some(id) = &up_id {
                            apply(&state, Ok(up_cfg.moved(id, true)), "Moved up.");
                        }
                    },
                    "↑"
                }
                Button {
                    variant: ButtonVariant::Ghost,
                    size: ButtonSize::IconSm,
                    disabled: index.is_none_or(|i| i >= last_index),
                    title: "Move down",
                    onclick: move |_| {
                        if let Some(id) = &down_id {
                            apply(&state, Ok(down_cfg.moved(id, false)), "Moved down.");
                        }
                    },
                    "↓"
                }
                Button {
                    variant: ButtonVariant::Outline,
                    size: ButtonSize::Sm,
                    disabled: current.is_none(),
                    onclick: move |_| { if let Some(id) = edit_id.clone() { state.go(Page::RuleEdit(id)); } },
                    "Edit"
                }
                Button {
                    variant: ButtonVariant::Outline,
                    size: ButtonSize::Sm,
                    disabled: current.is_none(),
                    onclick: move |_| { if let Some(id) = copy_id.clone() { state.go(Page::RuleCreate(Some(id))); } },
                    "Duplicate"
                }
                Button {
                    variant: ButtonVariant::Outline,
                    size: ButtonSize::Sm,
                    disabled: current.is_none(),
                    onclick: move |_| confirm_delete.set(true),
                    "Delete"
                }
                Button { size: ButtonSize::Sm, onclick: move |_| state.go(Page::RuleCreate(None)), "Create rule" }
            },
        }
        if let Some(problem) = (state.config_problem)() {
            BadFile { problem }
        }
        if config.rules().is_empty() {
            Card {
                CardContent {
                    Empty {
                        EmptyHeader {
                            EmptyTitle { "No rules yet" }
                            EmptyDescription {
                                "A rule picks an AWS resource type, such as AWS::EC2::Volume, and the property "
                                "values that count as waste. Start blank or from a template."
                            }
                        }
                        EmptyContent {
                            Button { onclick: move |_| state.go(Page::RuleCreate(None)), "Create rule" }
                        }
                    }
                }
            }
        } else {
            Card {
                CardContent { class: "pt-6",
                    TableWrapper { class: "max-h-none",
                        Table {
                            TableHeader {
                                TableRow {
                                    TableHead { class: "w-10", span { class: "sr-only", "Select" } }
                                    TableHead { class: "w-14", "On" }
                                    TableHead { "Name" }
                                    TableHead { "Resource type" }
                                    TableHead { "Regions" }
                                    TableHead { class: "text-right", "Last findings" }
                                }
                            }
                            TableBody {
                                for rule in config.rules().iter().cloned() {
                                    {
                                        let id = rule.id().clone();
                                        let is_selected = current.as_ref() == Some(&id);
                                        let (pick_id, check_id, open_id) = (id.clone(), id.clone(), id.clone());
                                        let toggle_cfg = config.clone();
                                        let toggle_rule = rule.clone();
                                        let found = counts.as_ref().and_then(|c| c.get(&id).copied());
                                        rsx! {
                                            TableRow {
                                                key: "{id}",
                                                class: "cursor-pointer",
                                                data_state: if is_selected { "selected" } else { "" },
                                                onclick: move |_| selected.set(Some(pick_id.clone())),
                                                TableCell { class: "py-2",
                                                    Checkbox {
                                                        checked: is_selected,
                                                        aria_label: "Select {rule.name()}",
                                                        on_change: move |on: bool| selected.set(on.then(|| check_id.clone())),
                                                    }
                                                }
                                                TableCell { class: "py-2",
                                                    div { onclick: move |e| e.stop_propagation(),
                                                        Switch {
                                                            checked: rule.is_enabled(),
                                                            aria_label: "Run {rule.name()}",
                                                            on_change: move |on: bool| {
                                                                let next = toggle_cfg
                                                                    .with_rule(Some(toggle_rule.id()), toggle_rule.with_enabled(on))
                                                                    .map_err(|e| e.to_string());
                                                                let word = if on { "on" } else { "off" };
                                                                apply(&state, next, &format!("{} is {word}.", toggle_rule.name()));
                                                            },
                                                        }
                                                    }
                                                }
                                                TableCell { class: "max-w-[320px] py-2",
                                                    div { onclick: move |e| e.stop_propagation(),
                                                        TextLink { onclick: move |_| state.go(Page::Rule(open_id.clone())), "{rule.name()}" }
                                                    }
                                                    p { class: "truncate font-mono text-xs text-muted-foreground", title: "{summary(&rule)}", "{summary(&rule)}" }
                                                }
                                                TableCell { class: "py-2 font-mono text-xs", "{rule.resource_type()}" }
                                                TableCell { class: "max-w-[200px] truncate py-2 text-xs text-muted-foreground", "{regions_text(&rule)}" }
                                                TableCell { class: "py-2 text-right tabular-nums",
                                                    match found {
                                                        Some(0) => rsx! { span { class: "text-success", "0" } },
                                                        Some(n) => rsx! { Badge { variant: BadgeVariant::Warning, "{n}" } },
                                                        None => rsx! { span { class: "text-muted-foreground", title: "Open Audit to run the rules", "—" } },
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    p { class: "pt-3 text-xs text-muted-foreground",
                        "Select a rule to edit, duplicate, delete, or move it. Last findings are from the latest audit run."
                    }
                }
            }
        }
        DeleteDialog {
            open: confirm_delete(),
            name: picked_rule.as_ref().map(|r| r.name().to_owned()).unwrap_or_default(),
            on_close: move |()| confirm_delete.set(false),
            on_delete: move |()| {
                confirm_delete.set(false);
                if let Some(id) = &del_id {
                    let name = del_cfg.get(id).map(|r| r.name().to_owned()).unwrap_or_default();
                    if apply(&state, Ok(del_cfg.without(id)), &format!("Deleted {name}.")) {
                        selected.set(None);
                    }
                }
            },
        }
    }
}

/// "Delete rule?" with Cancel and Delete.
#[component]
fn DeleteDialog(open: bool, name: String, on_close: EventHandler<()>, on_delete: EventHandler<()>) -> Element {
    rsx! {
        AlertDialog {
            AlertDialogContent { class: "max-w-md", open, on_close: move |()| on_close.call(()),
                AlertDialogHeader {
                    AlertDialogTitle { "Delete rule?" }
                    AlertDialogDescription { "{name} will be deleted for good. The audit stops checking it." }
                }
                AlertDialogFooter { class: "mt-6",
                    AlertDialogClose { onclick: move |_| on_close.call(()), "Cancel" }
                    AlertDialogAction {
                        class: "bg-destructive text-white hover:bg-destructive/90",
                        onclick: move |_| on_delete.call(()),
                        "Delete"
                    }
                }
            }
        }
    }
}

/// Shown when the rule file could not be read.
#[component]
fn BadFile(problem: String) -> Element {
    let mut state = use_context::<AppState>();
    rsx! {
        Alert { variant: AlertVariant::Destructive, class: "mb-4",
            AlertTitle { "Your saved rules could not be read" }
            AlertDescription { class: "flex flex-col gap-2",
                p { class: "selectable break-words", "{problem}" }
                p { "Until this is fixed, no rules run. Hawkins will not overwrite the file on its own." }
                div {
                    Button {
                        variant: ButtonVariant::Outline,
                        size: ButtonSize::Sm,
                        onclick: move |_| match store::set_aside(store::RULES) {
                            Ok(path) => {
                                state.config_problem.set(None);
                                state.audit_config.set(AuditConfig::default());
                                state.success(format!("Moved the old file to {}.", path.display()));
                            }
                            Err(e) => state.error(store::describe(&e)),
                        },
                        "Keep the file as a backup and start fresh"
                    }
                }
            }
        }
    }
}

/// Create a rule: blank, from a template, or as a copy of `from`.
#[component]
pub(crate) fn RuleCreatePage(from: Option<RuleId>) -> Element {
    let state = use_context::<AppState>();
    let mut template = use_signal(|| BLANK.to_owned());
    let copy_of = from.as_ref().and_then(|id| state.audit_config.read().get(id).cloned());
    let templates = example_rules();
    let chosen = template();
    let start = match &copy_of {
        Some(rule) => {
            let mut copy = Editing::from_draft(None, &rule.to_draft());
            copy.name = format!("{} (copy)", copy.name);
            copy
        }
        None => templates.iter().find(|d| d.id == chosen).map_or_else(Editing::new_rule, |d| Editing::from_draft(None, d)),
    };
    let mut options = vec![(BLANK.to_owned(), "Blank rule".to_owned())];
    options.extend(templates.iter().map(|d| (d.id.clone(), format!("{} ({})", d.name, d.resource_type))));
    let description = copy_of.as_ref().map_or_else(
        || "Pick a resource type and the property values that count as waste.".to_owned(),
        |r| format!("A copy of {}. Change what you need and create it.", r.name()),
    );

    rsx! {
        Crumbs { trail: vec![("Audit rules".to_owned(), Page::Rules)], current: "Create rule" }
        PageHeader { title: "Create rule", description }
        div { class: "flex flex-col gap-4",
            if copy_of.is_none() {
                Container {
                    title: "Start from a template",
                    description: "Templates are examples to change, not checks Hawkins runs on its own.",
                    Choice {
                        value: chosen.clone(),
                        options,
                        class: "w-full max-w-xl",
                        // A new template replaces the form.
                        on_pick: move |key: String| template.set(key),
                    }
                }
            }
            RuleForm {
                key: "{chosen}",
                start,
                create: true,
                on_cancel: move |()| state.go(Page::Rules),
                on_saved: move |(id, name): (RuleId, String)| {
                    state.go_now(Page::Rule(id));
                    state.success(format!("Created {name}."));
                },
            }
        }
    }
}

/// Edit a saved rule.
#[component]
pub(crate) fn RuleEditPage(id: RuleId) -> Element {
    let state = use_context::<AppState>();
    let rule = state.audit_config.read().get(&id).cloned();
    let Some(rule) = rule else { return rsx! { Missing {} } };
    let back = id.clone();
    rsx! {
        Crumbs {
            trail: vec![("Audit rules".to_owned(), Page::Rules), (rule.name().to_owned(), Page::Rule(id.clone()))],
            current: "Edit",
        }
        PageHeader { title: "Edit {rule.name()}" }
        RuleForm {
            start: Editing::from_draft(Some(id.clone()), &rule.to_draft()),
            create: false,
            on_cancel: move |()| state.go(Page::Rule(back.clone())),
            on_saved: move |(id, name): (RuleId, String)| {
                state.go_now(Page::Rule(id));
                state.success(format!("Saved {name}."));
            },
        }
    }
}

/// A rule ID that is not saved (for example, deleted in another window).
#[component]
fn Missing() -> Element {
    let state = use_context::<AppState>();
    rsx! {
        Crumbs { trail: vec![("Audit rules".to_owned(), Page::Rules)], current: "Not found" }
        Card {
            CardContent {
                Empty {
                    EmptyHeader {
                        EmptyTitle { "Rule not found" }
                        EmptyDescription { "It may have been deleted." }
                    }
                    EmptyContent {
                        Button { variant: ButtonVariant::Outline, onclick: move |_| state.go(Page::Rules), "Back to Audit rules" }
                    }
                }
            }
        }
    }
}

/// One rule: what it checks, and what it found in the latest audit.
#[component]
pub(crate) fn RulePage(id: RuleId) -> Element {
    let mut state = use_context::<AppState>();
    let feeds = use_context::<Feeds>();
    let mut confirm_delete = use_signal(|| false);
    let config = state.audit_config.read().clone();
    let Some(rule) = config.get(&id).cloned() else { return rsx! { Missing {} } };
    let (batch, busy) = snapshot(&feeds.audit);
    let findings: Vec<(ProfileName, hawkins_core::Finding)> = batch
        .as_ref()
        .map(|b| {
            b.loaded().flat_map(|(p, l)| l.value.of_rule(&id).map(move |f| (p.clone(), f.clone()))).collect()
        })
        .unwrap_or_default();
    let several = state.selected.read().len() > 1;
    let (edit_id, copy_id, filter_id) = (id.clone(), id.clone(), id.clone());
    let (toggle_cfg, toggle_rule, del_cfg, del_id) = (config.clone(), rule.clone(), config, id.clone());
    let name = rule.name().to_owned();
    let filter_name = name.clone();
    let count = findings.len();

    rsx! {
        Crumbs { trail: vec![("Audit rules".to_owned(), Page::Rules)], current: "{name}" }
        PageHeader {
            title: "{name}",
            description: if rule.note().is_empty() { None } else { Some(rule.note().to_owned()) },
            actions: rsx! {
                label { class: "mr-2 flex items-center gap-2 text-sm",
                    Switch {
                        checked: rule.is_enabled(),
                        aria_label: "Rule is on",
                        on_change: move |on: bool| {
                            let next = toggle_cfg.with_rule(Some(toggle_rule.id()), toggle_rule.with_enabled(on)).map_err(|e| e.to_string());
                            let word = if on { "on" } else { "off" };
                            apply(&state, next, &format!("{} is {word}.", toggle_rule.name()));
                        },
                    }
                    if rule.is_enabled() { "On" } else { "Off" }
                }
                Button { variant: ButtonVariant::Outline, size: ButtonSize::Sm, onclick: move |_| confirm_delete.set(true), "Delete" }
                Button { variant: ButtonVariant::Outline, size: ButtonSize::Sm, onclick: move |_| state.go(Page::RuleCreate(Some(copy_id.clone()))), "Duplicate" }
                Button { size: ButtonSize::Sm, onclick: move |_| state.go(Page::RuleEdit(edit_id.clone())), "Edit" }
            },
        }
        div { class: "flex flex-col gap-4",
            Container { title: "What it checks",
                dl { class: "grid grid-cols-1 gap-x-8 gap-y-4 text-sm md:grid-cols-2",
                    Detail { label: "Resource type", span { class: "font-mono", "{rule.resource_type()}" } }
                    Detail { label: "Regions", "{regions_text(&rule)}" }
                    Detail { label: "Conditions",
                        if rule.conditions().is_empty() {
                            "None: every resource of this type is a finding."
                        } else {
                            div { class: "flex flex-col gap-1",
                                span { class: "text-muted-foreground",
                                    if rule.match_mode() == MatchMode::Any { "Any of these passes:" } else { "All of these pass:" }
                                }
                                for (i, c) in rule.conditions().iter().enumerate() {
                                    code { key: "{i}", class: "w-fit rounded bg-muted px-1.5 py-0.5 font-mono text-xs",
                                        "{c.path()} {c.op()} {c.value_text()}"
                                    }
                                }
                            }
                        }
                    }
                    Detail { label: "Shown with each finding",
                        if rule.shown().is_empty() {
                            "Nothing extra"
                        } else {
                            span { class: "font-mono text-xs", {rule.shown().iter().map(|p| p.as_str().to_owned()).collect::<Vec<_>>().join(", ")} }
                        }
                    }
                    Detail { label: "Reads each resource in full", if rule.full_details() { "Yes" } else { "No" } }
                    if let Some(filter) = rule.list_filter() {
                        Detail { label: "List filter", code { class: "font-mono text-xs", "{filter}" } }
                    }
                }
            }
            Container {
                title: "Latest findings",
                description: if rule.is_enabled() && busy && batch.is_none() {
                    "Running the audit…".to_owned()
                } else if rule.is_enabled() {
                    format!("{count} resources matched in the latest audit.")
                } else {
                    "This rule is off, so the audit does not run it.".to_owned()
                },
                actions: rsx! {
                    Button {
                        variant: ButtonVariant::Outline,
                        size: ButtonSize::Sm,
                        onclick: move |_| {
                            state.audit_filters.set(vec![AuditFilter::rule(filter_id.as_str(), &filter_name)]);
                            state.go(Page::Audit);
                        },
                        "Open in Audit"
                    }
                },
                if rule.is_enabled() {
                    if batch.is_none() {
                        Loading { text: "Running the audit…" }
                    } else if findings.is_empty() {
                        p { class: "text-sm text-success", "Nothing matched." }
                    } else {
                        TableWrapper { class: "max-h-none",
                            Table {
                                TableHeader {
                                    TableRow {
                                        if several { TableHead { "Profile" } }
                                        TableHead { "Region" }
                                        TableHead { "Resource" }
                                        TableHead { "Details" }
                                    }
                                }
                                TableBody {
                                    for (i, (profile, finding)) in findings.iter().take(RULE_PAGE_FINDINGS).enumerate() {
                                        TableRow { key: "{i}",
                                            if several { TableCell { class: "py-2 text-muted-foreground", "{profile}" } }
                                            TableCell { class: "py-2 font-mono text-xs", "{finding.region()}" }
                                            TableCell { class: "max-w-[280px] truncate py-2 font-mono text-xs", span { title: "{finding.resource_id()}", "{finding.resource_id()}" } }
                                            TableCell { class: "max-w-[320px] truncate py-2 text-muted-foreground", "{finding.detail()}" }
                                        }
                                    }
                                }
                            }
                        }
                        if count > RULE_PAGE_FINDINGS {
                            p { class: "text-xs text-muted-foreground", "Showing {RULE_PAGE_FINDINGS} of {count}. Open in Audit for all of them." }
                        }
                    }
                }
            }
        }
        DeleteDialog {
            open: confirm_delete(),
            name: name.clone(),
            on_close: move |()| confirm_delete.set(false),
            on_delete: move |()| {
                confirm_delete.set(false);
                let next = del_cfg.without(&del_id);
                match commit(state, next) {
                    Ok(()) => {
                        state.go_now(Page::Rules);
                        state.success(format!("Deleted {name}."));
                    }
                    Err(e) => state.error(format!("Not deleted: {e}")),
                }
            },
        }
    }
}

/// A label over a value, in a details grid.
#[component]
fn Detail(label: String, children: Element) -> Element {
    rsx! {
        div { class: "flex flex-col gap-1",
            dt { class: "text-xs text-muted-foreground", "{label}" }
            dd { {children} }
        }
    }
}

/// The rule form for Create and Edit. Marks the page as changed while it differs from
/// `start`, so leaving asks first.
#[component]
fn RuleForm(start: Editing, create: bool, on_cancel: EventHandler<()>, on_saved: EventHandler<(RuleId, String)>) -> Element {
    let mut state = use_context::<AppState>();
    let profile = state.selected.read().first().cloned();
    let mut form = use_signal(|| start.clone());
    let mut error = use_signal(|| None::<String>);
    // The type whose properties are shown. Set by the button, not on every key press.
    let mut schema_for = use_signal(|| None::<String>);
    let mut sample = use_signal(String::new);

    let baseline = start.clone();
    use_effect(move || {
        let changed = *form.read() != baseline;
        if *state.dirty.peek() != changed {
            state.dirty.set(changed);
        }
    });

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
            let (id, name) = (rule.id().clone(), rule.name().to_owned());
            config.with_rule(current.original.as_ref(), rule).map_err(|e| e.to_string()).map(|c| (c, id, name))
        });
        match result.and_then(|(c, id, name)| commit(state, c).map(|()| (id, name))) {
            Ok(done) => on_saved.call(done),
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
        _ => "Pick a profile at the top to get type suggestions, or type any type name.".to_owned(),
    };
    let current = form();
    let property_names: Vec<String> = match &*schema.read() {
        Some(Some(Ok(s))) => s.properties().iter().map(|p| p.name().to_owned()).collect(),
        _ => Vec::new(),
    };

    rsx! {
        div { class: "flex flex-col gap-4",
            Container { title: "Rule", description: "Every resource of the type, in the chosen regions, that passes the conditions is a finding.",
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
                }
                SchemaPanel {
                    schema: schema.read().clone().flatten(),
                    loading: asked && schema.read().is_none(),
                    on_pick: move |name: String| form.write().add_row(&name),
                }
                div { class: "flex flex-col gap-2",
                    div { class: "flex flex-wrap items-center justify-between gap-2",
                        Label { "Conditions" }
                        div { class: "flex items-center gap-2",
                            Select {
                                class: "w-52",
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
                            Button { variant: ButtonVariant::Outline, size: ButtonSize::Sm, onclick: move |_| form.write().add_row(""), "Add condition" }
                        }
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
            }
            Card {
                CardContent { class: "pt-6",
                    Collapsible {
                        CollapsibleTrigger { class: "text-sm font-medium hover:underline", "Additional settings" }
                        CollapsibleContent {
                            div { class: "grid grid-cols-1 gap-4 pt-4 md:grid-cols-2",
                                Field { label: "Regions", hint: "Comma separated, such as us-east-1, eu-west-1. Empty means every enabled region.",
                                    Input {
                                        class: "font-mono",
                                        list: "region-hints",
                                        placeholder: "every enabled region",
                                        value: "{current.regions}",
                                        oninput: move |e: FormEvent| form.write().regions = e.value(),
                                    }
                                }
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
                                        checked: current.enabled,
                                        aria_label: "Rule is on",
                                        on_change: move |on: bool| form.write().enabled = on,
                                    }
                                    div {
                                        Label { "Rule is on" }
                                        p { class: "text-xs text-muted-foreground", "Off rules are kept but do not run." }
                                    }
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
                                Field {
                                    label: "List filter",
                                    hint: "JSON object for types that need a parent to be listed, such as {{\"ClusterName\": \"prod\"}} for AWS::EKS::Nodegroup. Usually empty.",
                                    Textarea {
                                        class: "font-mono",
                                        rows: 2,
                                        value: "{current.list_filter}",
                                        oninput: move |e: FormEvent| form.write().list_filter = e.value(),
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Card {
                CardContent { class: "pt-6",
                    Collapsible {
                        CollapsibleTrigger { class: "text-sm font-medium hover:underline", "Test on a sample resource" }
                        CollapsibleContent {
                            div { class: "pt-4",
                                TryIt { form: current.clone(), sample: sample(), on_sample: move |text: String| sample.set(text) }
                            }
                        }
                    }
                }
            }
            if let Some(e) = error() {
                Alert { variant: AlertVariant::Destructive,
                    AlertTitle { "The rule was not saved" }
                    AlertDescription { p { class: "selectable", "{e}" } }
                }
            }
            div { class: "flex justify-end gap-2",
                Button { variant: ButtonVariant::Ghost, onclick: move |_| on_cancel.call(()), "Cancel" }
                Button { onclick: save, if create { "Create rule" } else { "Save changes" } }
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

async fn load_types(profile: Option<ProfileName>) -> Result<Vec<ResourceType>, Problem> {
    let Some(profile) = profile else { return Ok(Vec::new()) };
    let session = Session::connect(profile).await?;
    Ok(fetch_resource_types(&session).await?)
}

async fn load_schema(profile: Option<ProfileName>, wanted: Option<String>) -> Option<Result<ResourceSchema, Problem>> {
    let wanted = wanted?;
    let Some(profile) = profile else {
        return Some(Err(Problem::input("Pick a profile at the top to read resource types from AWS.")));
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
