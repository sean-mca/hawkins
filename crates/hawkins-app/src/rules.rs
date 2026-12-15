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

use dioxus::prelude::*;
use hawkins_aws::{Session, fetch_resource_schema, fetch_resource_types};
use hawkins_core::{
    AuditConfig, AuditRule, ConditionDraft, MatchMode, Operator, ProfileName, RegionScope, ResourceSchema,
    ResourceType, RuleDraft, RuleId, example_rules,
};

use crate::audit::AuditFilter;
use crate::builder::RuleBuilder;
use crate::feed::snapshot;
use crate::nav::{Crumbs, Page, PageHeader};
use crate::shared::{Choice, Container, Loading, Problem, TextLink};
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
use crate::ui::empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle};
use crate::ui::label::Label;
use crate::ui::switch::Switch;
use crate::ui::table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow, TableWrapper};
use crate::{AppState, Feeds};

/// Findings listed on a rule's page. "Open in Audit" shows all of them.
const RULE_PAGE_FINDINGS: usize = 20;
/// Template value meaning "start blank".
const BLANK: &str = "";

pub(crate) const REGION_HINTS: [&str; 17] = [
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

/// One condition row in the editor. `id` keeps the row's identity while others are removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) id: u64,
    pub(crate) path: String,
    pub(crate) op: Operator,
    pub(crate) value: String,
}

impl Row {
    /// An empty condition, for the "Add a condition" editor.
    pub(crate) fn blank() -> Self {
        Self { id: 0, path: String::new(), op: Operator::Equals, value: String::new() }
    }
}

/// The rule being edited, as plain text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Editing {
    /// The saved rule this replaces, or `None` for a new rule.
    pub(crate) original: Option<RuleId>,
    pub(crate) name: String,
    pub(crate) note: String,
    pub(crate) enabled: bool,
    pub(crate) resource_type: String,
    pub(crate) regions: String,
    pub(crate) match_mode: MatchMode,
    pub(crate) rows: Vec<Row>,
    pub(crate) show: String,
    pub(crate) full_details: bool,
    pub(crate) list_filter: String,
    next_row: u64,
}

impl Editing {
    pub(crate) fn new_rule() -> Self {
        Self::from_draft(None, &RuleDraft {
            // Empty: the builder offers the rule's sentence as the name.
            name: String::new(),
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

    pub(crate) fn add_condition(&mut self, path: &str, op: Operator, value: &str) {
        self.rows.push(Row { id: self.next_row, path: path.to_owned(), op, value: value.to_owned() });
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
    pub(crate) fn to_rule(&self, config: &AuditConfig) -> Result<AuditRule, String> {
        let id = match &self.original {
            Some(id) => id.clone(),
            None => RuleId::from_name(&self.name, &config.ids()),
        };
        AuditRule::new(&self.to_draft(&id)).map_err(|e| e.to_string())
    }
}

/// Splits comma- or newline-separated text into trimmed, non-empty parts.
pub(crate) fn split_list(text: &str) -> Vec<String> {
    text.split([',', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

/// Saves the new rules to disk, then makes them current. On a write error nothing changes.
pub(crate) fn commit(mut state: AppState, config: AuditConfig) -> Result<(), String> {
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
    let join = if rule.match_mode() == MatchMode::Any { " or " } else { " and " };
    rule.conditions().iter().map(hawkins_core::Condition::phrase).collect::<Vec<_>>().join(join)
}

fn regions_text(rule: &AuditRule) -> String {
    match rule.regions() {
        RegionScope::Only(set) => set.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "),
        _ => "default (set on the Audit page)".to_owned(),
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
            RuleBuilder {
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
        RuleBuilder {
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

pub(crate) async fn load_types(profile: Option<ProfileName>) -> Result<Vec<ResourceType>, Problem> {
    let Some(profile) = profile else { return Ok(Vec::new()) };
    let session = Session::connect(profile).await?;
    Ok(fetch_resource_types(&session).await?)
}

pub(crate) async fn load_schema(profile: Option<ProfileName>, wanted: Option<String>) -> Option<Result<ResourceSchema, Problem>> {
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
pub(crate) fn Field(label: String, #[props(into, optional)] hint: Option<String>, children: Element) -> Element {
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
