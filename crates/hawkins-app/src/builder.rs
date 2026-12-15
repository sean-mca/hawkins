//! The rule builder for Create rule and Edit rule, built on a sample of real resources.
//!
//! Patterns from Cloudscape: a single-page create flow, a property filter for conditions
//! (tokens, values suggested from the data, match all or any, a live match count), and a
//! split panel (here a [`Sheet`]) that shows one sampled resource and adds its values as
//! conditions.
//!
//! Picking a resource type loads a sample: one list call and a full read of up to
//! [`hawkins_core::MAX_SAMPLE`] resources, with the first picked profile. Samples are kept in
//! memory for the session ([`SampleCache`]) and never written to disk, since they can hold
//! resource settings. Every edit is tested on the sample at once, with no AWS call.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dioxus::prelude::*;
use hawkins_aws::{Session, fetch_samples};
use hawkins_core::{
    Condition, Date, FieldKind, FieldProfile, MatchMode, Operator, ProfileName, PropertyPath, Region, ResourceSchema,
    ResourceType, RuleId, Sample, ValueKind, default_name, explain, field_label, field_values, rule_sentence,
};
use serde_json::Value;

use crate::AppState;
use crate::rules::{Editing, Field, REGION_HINTS, Row, commit, load_schema, load_types, split_list};
use crate::shared::{Choice, Container, Loading, Problem, ProblemView};
use crate::ui::alert::{Alert, AlertDescription, AlertTitle, AlertVariant};
use crate::ui::badge::{Badge, BadgeVariant};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::ui::card::{Card, CardContent};
use crate::ui::collapsible::{Collapsible, CollapsibleContent, CollapsibleTrigger};
use crate::ui::input::Input;
use crate::ui::label::Label;
use crate::ui::sheet::{Sheet, SheetBody, SheetContent, SheetDescription, SheetHeader, SheetTitle};
use crate::ui::switch::Switch;
use crate::ui::table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow, TableWrapper};
use crate::ui::textarea::Textarea;
use crate::ui::toggle_group::{ToggleGroup, ToggleGroupItem, ToggleGroupVariant};

/// Value columns in the sample table.
const VALUE_COLUMNS: usize = 3;
/// Suggested fields shown as buttons.
const SUGGESTED_FIELDS: usize = 10;

/// What one sample was read for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SampleKey {
    profile: ProfileName,
    resource_type: ResourceType,
    /// `None` means the profile's region.
    region: Option<Region>,
    list_filter: Option<String>,
}

/// Samples read this session, so opening a rule again does not read AWS again.
#[derive(Clone, Copy)]
pub(crate) struct SampleCache(pub(crate) Signal<BTreeMap<SampleKey, Arc<Sample>>>);

/// A sample to show. `fresh` above zero skips the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SampleRequest {
    key: SampleKey,
    fresh: u64,
}

/// The sample key for the form's type, the sample region, and the list filter.
fn sample_key(profile: Option<ProfileName>, form: &Editing, region: &str) -> Result<SampleKey, String> {
    let profile = profile.ok_or_else(|| "Pick a profile at the top to load a sample.".to_owned())?;
    let resource_type = ResourceType::new(form.resource_type.trim()).map_err(|e| e.to_string())?;
    let region = match region.trim() {
        "" => None,
        code => Some(Region::new(code).map_err(|_| format!("{code} is not a region code."))?),
    };
    let filter = form.list_filter.trim();
    let list_filter = if filter.is_empty() {
        None
    } else {
        match serde_json::from_str::<Value>(filter) {
            Ok(v @ Value::Object(_)) => Some(v.to_string()),
            _ => return Err("The list filter is not a JSON object.".to_owned()),
        }
    };
    Ok(SampleKey { profile, resource_type, region, list_filter })
}

async fn load_sample(request: Option<SampleRequest>, cache: SampleCache) -> Option<Result<Arc<Sample>, Problem>> {
    let request = request?;
    if request.fresh == 0
        && let Some(hit) = cache.0.peek().get(&request.key).cloned()
    {
        return Some(Ok(hit));
    }
    let key = request.key.clone();
    let result: Result<Sample, Problem> = async {
        let session = Session::connect(key.profile.clone()).await?;
        Ok(fetch_samples(&session, &key.resource_type, key.region.as_ref(), key.list_filter.as_deref()).await?)
    }
    .await;
    Some(result.map(|sample| {
        let sample = Arc::new(sample);
        let mut store = cache.0;
        store.write().insert(request.key, Arc::clone(&sample));
        sample
    }))
}

/// Text of a found value: strings as is, others as JSON.
fn short(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

/// The check and value a sampled value turns into when added as a condition.
fn condition_for(kind: Option<FieldKind>, value: Option<&str>) -> (Operator, String) {
    match (kind, value) {
        (_, None) => (Operator::Empty, String::new()),
        (Some(FieldKind::Bool), Some("true")) => (Operator::IsTrue, String::new()),
        (Some(FieldKind::Bool), Some(_)) => (Operator::IsFalse, String::new()),
        (_, Some(v)) => (Operator::Equals, v.to_owned()),
    }
}

/// Every check, the ones that suit `kind` first.
fn operator_options(kind: Option<FieldKind>) -> Vec<(String, String)> {
    let first: &[Operator] = kind.map_or(&[], FieldKind::operators);
    first
        .iter()
        .copied()
        .chain(Operator::ALL.into_iter().filter(|o| !first.contains(o)))
        .map(|o| (o.slug().to_owned(), o.label().to_owned()))
        .collect()
}

/// `n resources` with the right word.
fn resources(n: usize) -> String {
    if n == 1 { "1 resource".to_owned() } else { format!("{n} resources") }
}

/// Create or Edit rule. Marks the page as changed while it differs from `start`, so leaving
/// asks first.
#[component]
pub(crate) fn RuleBuilder(
    start: Editing,
    create: bool,
    on_cancel: EventHandler<()>,
    on_saved: EventHandler<(RuleId, String)>,
) -> Element {
    let mut state = use_context::<AppState>();
    let cache = use_context::<SampleCache>();
    let profile = state.selected.read().first().cloned();
    let mut form = use_signal(|| start.clone());
    let mut error = use_signal(|| None::<String>);
    let first_region = split_list(&start.regions).into_iter().next().unwrap_or_default();
    let mut sample_region = use_signal(|| first_region);
    let mut request = use_signal(|| None::<SampleRequest>);
    let mut refreshes = use_signal(|| 0_u64);
    let mut inspect = use_signal(|| None::<usize>);
    let mut draft = use_signal(Row::blank);
    let mut editing_row = use_signal(|| None::<u64>);
    let mut draft_error = use_signal(|| None::<String>);
    let mut key_error = use_signal(|| None::<String>);

    let baseline = start.clone();
    use_effect(move || {
        let changed = *form.read() != baseline;
        if *state.dirty.peek() != changed {
            state.dirty.set(changed);
        }
    });

    let types_profile = profile.clone();
    let types = use_resource(use_reactive!(|(types_profile)| load_types(types_profile)));

    // A known type (picked from the list, or the saved rule's own) loads its sample.
    let start_type = start.resource_type.clone();
    use_effect(move || {
        let current = form.read();
        let typed = current.resource_type.trim();
        let known = typed == start_type.trim()
            || matches!(&*types.read(), Some(Ok(list)) if list.iter().any(|t| t.as_str() == typed));
        if !known || typed.is_empty() {
            return;
        }
        let picked = state.selected.read().first().cloned();
        let Ok(key) = sample_key(picked, &current, &sample_region.read()) else { return };
        if request.peek().as_ref().map(|r| &r.key) != Some(&key) {
            request.set(Some(SampleRequest { key, fresh: 0 }));
        }
    });

    let sample = use_resource(move || load_sample(request(), cache));
    let schema = use_resource(move || {
        let wanted = request();
        async move {
            let wanted = wanted?;
            load_schema(Some(wanted.key.profile), Some(wanted.key.resource_type.to_string())).await
        }
    });

    let mut load = move |fresh: bool| {
        let picked = state.selected.read().first().cloned();
        match sample_key(picked, &form.read(), &sample_region.read()) {
            Ok(key) => {
                key_error.set(None);
                let nonce = if fresh {
                    let next = refreshes().saturating_add(1);
                    refreshes.set(next);
                    next
                } else {
                    0
                };
                request.set(Some(SampleRequest { key, fresh: nonce }));
            }
            Err(e) => key_error.set(Some(e)),
        }
    };

    let current = form();
    let today = Date::today_utc().ok();
    let conditions: Vec<(Row, Condition)> = current
        .rows
        .iter()
        .filter_map(|r| Condition::new(&r.path, r.op, &r.value).ok().map(|c| (r.clone(), c)))
        .collect();
    let only_conditions: Vec<Condition> = conditions.iter().map(|(_, c)| c.clone()).collect();
    let sentence = rule_sentence(&current.resource_type, current.match_mode, &only_conditions);

    let loading = request.read().is_some() && sample.pending();
    let sample_state: Option<Result<Arc<Sample>, Problem>> = sample.read().clone().flatten();
    let loaded: Option<Arc<Sample>> = match &sample_state {
        Some(Ok(s)) if s.resource_type().as_str() == current.resource_type.trim() => Some(Arc::clone(s)),
        _ => None,
    };
    let stale_type = match &sample_state {
        Some(Ok(s)) if s.resource_type().as_str() != current.resource_type.trim() => Some(s.resource_type().to_string()),
        _ => None,
    };
    let fields: Vec<FieldProfile> = loaded.as_ref().map(|s| s.fields(true)).unwrap_or_default();
    let kinds: BTreeMap<String, FieldKind> = fields.iter().map(|f| (f.path().to_owned(), f.kind())).collect();
    let schema_now: Option<Result<ResourceSchema, Problem>> = schema.read().clone().flatten();
    let schema_ok = match &schema_now {
        Some(Ok(s)) if s.resource_type().as_str() == current.resource_type.trim() => Some(s.clone()),
        _ => None,
    };
    let known_paths: BTreeSet<String> = fields.iter().map(|f| f.path().to_owned()).collect();
    let schema_only: Vec<String> = schema_ok
        .as_ref()
        .map(|s| s.properties().iter().map(|p| p.name().to_owned()).filter(|n| !known_paths.contains(n)).collect())
        .unwrap_or_default();

    // Each sampled resource, tested as the audit would: listed or full properties.
    let explained: Vec<(String, hawkins_core::Explanation, Value)> = match (&loaded, today) {
        (Some(s), Some(day)) => s
            .resources()
            .iter()
            .map(|r| {
                let props = r.props(current.full_details);
                (r.id().to_owned(), explain(&only_conditions, current.match_mode, props, day), props.clone())
            })
            .collect(),
        _ => Vec::new(),
    };
    let total = explained.len();
    let matched = explained.iter().filter(|(_, e, _)| e.matched()).count();
    let pass_counts: Vec<usize> = (0..conditions.len())
        .map(|i| explained.iter().filter(|(_, e, _)| e.checks().get(i).is_some_and(hawkins_core::Check::passed)).count())
        .collect();

    // Value columns: the condition paths, then the shown paths.
    let mut columns: Vec<PropertyPath> = Vec::new();
    for path in conditions.iter().map(|(_, c)| c.path().clone()).chain(
        split_list(&current.show).iter().filter_map(|s| PropertyPath::parse(s).ok()),
    ) {
        if columns.len() < VALUE_COLUMNS && !columns.iter().any(|c| c.as_str() == path.as_str()) {
            columns.push(path);
        }
    }

    let used_paths: Vec<PropertyPath> = conditions
        .iter()
        .map(|(_, c)| c.path().clone())
        .chain(split_list(&current.show).iter().filter_map(|s| PropertyPath::parse(s).ok()))
        .collect();
    let full_need = loaded.as_ref().and_then(|s| s.needs_full_read(used_paths.iter()));

    // The condition being written.
    let d = draft();
    let draft_field = fields.iter().find(|f| f.path() == d.path.trim()).cloned();
    let draft_kind = draft_field.as_ref().map(FieldProfile::kind);
    let draft_values: Vec<(String, usize)> = draft_field.as_ref().map(|f| f.top_values().to_vec()).unwrap_or_default();
    let suggested: Vec<FieldProfile> = {
        let mut tags: Vec<FieldProfile> = fields.iter().filter(|f| f.is_tag()).take(4).cloned().collect();
        let rest = fields.iter().filter(|f| !f.is_tag() && f.kind() != FieldKind::Empty);
        tags.extend(rest.take(SUGGESTED_FIELDS.saturating_sub(tags.len())).cloned());
        tags
    };

    let type_names: Vec<String> = match &*types.read() {
        Some(Ok(list)) => list.iter().map(ToString::to_string).collect(),
        _ => Vec::new(),
    };
    let types_note = match &*types.read() {
        None if profile.is_some() => "Loading the AWS resource type list…".to_owned(),
        Some(Ok(list)) if !list.is_empty() => format!("{} types. Pick one to load a sample.", list.len()),
        Some(Err(p)) => format!("Could not load the type list ({}). Type a name and press Load sample.", p.message),
        _ => "Pick a profile at the top to get type suggestions.".to_owned(),
    };

    let save_sentence = sentence.clone();
    let save = move |_| {
        let config = state.audit_config.read().clone();
        let mut current = form.read().clone();
        if current.name.trim().is_empty() {
            current.name = default_name(&save_sentence);
        }
        let result = current.to_rule(&config).and_then(|rule| {
            let (id, name) = (rule.id().clone(), rule.name().to_owned());
            config.with_rule(current.original.as_ref(), rule).map_err(|e| e.to_string()).map(|c| (c, id, name))
        });
        match result.and_then(|(c, id, name)| commit(state, c).map(|()| (id, name))) {
            Ok(done) => on_saved.call(done),
            Err(e) => error.set(Some(e)),
        }
    };

    let add_draft = move |_| {
        let d = draft();
        if let Err(e) = Condition::new(&d.path, d.op, &d.value) {
            draft_error.set(Some(e.to_string()));
            return;
        }
        draft_error.set(None);
        let target = editing_row();
        let mut f = form.write();
        match target.and_then(|id| f.rows.iter_mut().find(|r| r.id == id)) {
            Some(slot) => {
                d.path.trim().clone_into(&mut slot.path);
                slot.op = d.op;
                d.value.trim().clone_into(&mut slot.value);
            }
            None => f.add_condition(d.path.trim(), d.op, d.value.trim()),
        }
        editing_row.set(None);
        draft.set(Row::blank());
    };

    let inspected = inspect().and_then(|i| explained.get(i).cloned());
    let sample_note = match (&loaded, loading) {
        (_, true) => "Reading a sample from AWS…".to_owned(),
        (Some(s), _) => {
            let mut text = format!("{} sampled in {}", resources(s.resources().len()), s.region());
            if s.has_more() {
                text.push_str(", more exist");
            }
            if s.failed_reads() > 0 {
                text = format!("{text}. {} could not be read in full", s.failed_reads());
            }
            text.push('.');
            text
        }
        (None, _) => "No sample yet. Pick a type to load one. Nothing is changed in AWS.".to_owned(),
    };

    rsx! {
        div { class: "flex flex-col gap-4",
            Container {
                title: "Resource type",
                description: "{sample_note}",
                actions: rsx! {
                    Button {
                        variant: ButtonVariant::Outline,
                        size: ButtonSize::Sm,
                        disabled: loading,
                        onclick: move |_| load(loaded_is_some(&sample)),
                        if sample.read().is_some() { "Refresh sample" } else { "Load sample" }
                    }
                },
                div { class: "grid grid-cols-1 gap-4 md:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]",
                    Field { label: "Type", hint: "{types_note}",
                        Input {
                            class: "font-mono",
                            list: "resource-types",
                            placeholder: "AWS::EC2::Volume",
                            value: "{current.resource_type}",
                            oninput: move |e: FormEvent| form.write().resource_type = e.value(),
                        }
                    }
                    Field { label: "Sample region", hint: "Where the sample is read. Empty means the profile's region.",
                        Input {
                            class: "font-mono",
                            list: "region-hints",
                            placeholder: "profile's region",
                            value: "{sample_region}",
                            oninput: move |e: FormEvent| sample_region.set(e.value()),
                        }
                    }
                }
                if let Some(schema) = &schema_ok {
                    if !schema.can_list() || !schema.list_inputs().is_empty() {
                        div { class: "flex flex-wrap gap-2",
                            if !schema.can_list() {
                                Badge { variant: BadgeVariant::Destructive, "This type cannot be listed, so a rule on it finds nothing" }
                            }
                            if !schema.list_inputs().is_empty() {
                                Badge { variant: BadgeVariant::Warning, "Needs a list filter (Advanced) with: {schema.list_inputs().join(\", \")}" }
                            }
                        }
                    }
                }
                if let Some(e) = key_error() {
                    p { class: "text-xs text-destructive", "{e}" }
                }
                if let Some(old) = stale_type {
                    p { class: "text-xs text-muted-foreground", "The sample below is of {old}. Load a sample of the new type." }
                }
                if let Some(Err(problem)) = sample_state.clone() {
                    ProblemView { problem }
                }
            }

            Container {
                title: "Conditions",
                description: "A resource that passes is a finding. Values come from the sample.",
                actions: rsx! {
                    ToggleGroup { variant: ToggleGroupVariant::Outline, spacing: 0,
                        ToggleGroupItem {
                            title: "All conditions must pass",
                            pressed: current.match_mode != MatchMode::Any,
                            onclick: move |_| form.write().match_mode = MatchMode::All,
                            "Match all"
                        }
                        ToggleGroupItem {
                            title: "One condition is enough",
                            pressed: current.match_mode == MatchMode::Any,
                            onclick: move |_| form.write().match_mode = MatchMode::Any,
                            "Match any"
                        }
                    }
                },
                p { class: "text-sm",
                    span { class: "text-muted-foreground", "Finds: " }
                    span { class: "font-medium", "{sentence}" }
                }
                if !conditions.is_empty() {
                    div { class: "flex flex-wrap items-center gap-2",
                        for (i, (row, condition)) in conditions.iter().enumerate() {
                            {
                                let (edit_row, remove_id) = (row.clone(), row.id);
                                let passing = pass_counts.get(i).copied().unwrap_or(0);
                                let is_editing = editing_row() == Some(row.id);
                                rsx! {
                                    div {
                                        key: "{row.id}",
                                        class: if is_editing { "flex items-center rounded-md border border-ring bg-accent" } else { "flex items-center rounded-md border bg-card" },
                                        Button {
                                            variant: ButtonVariant::Ghost,
                                            size: ButtonSize::Sm,
                                            class: "font-normal",
                                            title: "Edit condition",
                                            onclick: move |_| {
                                                editing_row.set(Some(edit_row.id));
                                                draft.set(edit_row.clone());
                                                draft_error.set(None);
                                            },
                                            "{condition.phrase()}"
                                            if total > 0 {
                                                span { class: "text-xs text-muted-foreground tabular-nums", "{passing}/{total}" }
                                            }
                                        }
                                        Button {
                                            variant: ButtonVariant::Ghost,
                                            size: ButtonSize::IconSm,
                                            title: "Remove condition",
                                            onclick: move |_| {
                                                form.write().rows.retain(|r| r.id != remove_id);
                                                if editing_row() == Some(remove_id) {
                                                    editing_row.set(None);
                                                    draft.set(Row::blank());
                                                }
                                            },
                                            "×"
                                        }
                                    }
                                }
                            }
                        }
                        Button {
                            variant: ButtonVariant::Ghost,
                            size: ButtonSize::Sm,
                            onclick: move |_| {
                                form.write().rows.clear();
                                editing_row.set(None);
                            },
                            "Clear all"
                        }
                    }
                }
                div { class: "flex flex-col gap-2 rounded-lg border bg-muted/40 p-3",
                    Label { if editing_row().is_some() { "Edit condition" } else { "Add a condition" } }
                    div { class: "grid grid-cols-1 items-start gap-2 md:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)_minmax(0,1fr)_auto]",
                        div { class: "flex flex-col gap-1",
                            Input {
                                class: "font-mono",
                                list: "builder-fields",
                                placeholder: "Field, such as VolumeType",
                                value: "{d.path}",
                                oninput: move |e: FormEvent| {
                                    let path = e.value();
                                    let kind = kinds.get(path.trim()).copied();
                                    let mut next = draft.write();
                                    // A new field starts with the check that suits it best.
                                    if let Some(op) = kind.and_then(|k| k.operators().first().copied()) && editing_row().is_none() {
                                        next.op = op;
                                        if op.value_kind() == ValueKind::None {
                                            next.value.clear();
                                        }
                                    }
                                    next.path = path;
                                },
                            }
                            if let Some(field) = &draft_field {
                                span { class: "text-xs text-muted-foreground",
                                    "{field.label()} · {field.kind().label()} · set in {field.set_in()} of {field.of()}"
                                }
                            }
                        }
                        Choice {
                            key: "{d.path}",
                            value: d.op.slug().to_owned(),
                            options: operator_options(draft_kind),
                            class: "w-full",
                            on_pick: move |slug: String| {
                                if let Some(op) = Operator::from_slug(&slug) {
                                    let mut next = draft.write();
                                    next.op = op;
                                    if op.value_kind() == ValueKind::None {
                                        next.value.clear();
                                    }
                                }
                            },
                        }
                        Input {
                            class: "font-mono",
                            list: "builder-values",
                            placeholder: match d.op.value_kind() {
                                ValueKind::None => "no value needed",
                                ValueKind::List => "a, b, c",
                                ValueKind::Number => "100",
                                ValueKind::Days => "90",
                                _ => "value",
                            },
                            disabled: d.op.value_kind() == ValueKind::None,
                            value: "{d.value}",
                            oninput: move |e: FormEvent| draft.write().value = e.value(),
                        }
                        div { class: "flex gap-1",
                            Button { size: ButtonSize::Default, onclick: add_draft, if editing_row().is_some() { "Update" } else { "Add" } }
                            if editing_row().is_some() {
                                Button {
                                    variant: ButtonVariant::Ghost,
                                    onclick: move |_| {
                                        editing_row.set(None);
                                        draft.set(Row::blank());
                                        draft_error.set(None);
                                    },
                                    "Cancel"
                                }
                            }
                        }
                    }
                    if let Some(e) = draft_error() {
                        p { class: "text-xs text-destructive", "{e}" }
                    }
                    if d.op.value_kind() != ValueKind::None && !draft_values.is_empty() {
                        div { class: "flex flex-wrap items-center gap-1.5",
                            span { class: "text-xs text-muted-foreground", "Seen in the sample:" }
                            for (value, count) in draft_values.iter().cloned() {
                                {
                                let picked = value.clone();
                                rsx! {
                                Button {
                                    key: "{value}",
                                    variant: ButtonVariant::Outline,
                                    size: ButtonSize::Sm,
                                    class: "h-7 font-mono text-xs",
                                    onclick: move |_| {
                                        let mut next = draft.write();
                                        if next.op.value_kind() == ValueKind::List && !next.value.trim().is_empty() {
                                            next.value = format!("{}, {picked}", next.value.trim());
                                        } else {
                                            next.value.clone_from(&picked);
                                        }
                                    },
                                    "{value}"
                                    span { class: "text-muted-foreground", "{count}" }
                                }
                                }
                                }
                            }
                        }
                    }
                    if d.path.trim().is_empty() && !suggested.is_empty() {
                        div { class: "flex flex-wrap items-center gap-1.5",
                            span { class: "text-xs text-muted-foreground", "Fields in the sample:" }
                            for field in suggested.iter().cloned() {
                                {
                                let picked = field.clone();
                                rsx! {
                                Button {
                                    key: "{field.path()}",
                                    variant: ButtonVariant::Outline,
                                    size: ButtonSize::Sm,
                                    class: "h-7 text-xs",
                                    title: "{field.path()} · set in {field.set_in()} of {field.of()}",
                                    onclick: move |_| {
                                        let mut next = draft.write();
                                        picked.path().clone_into(&mut next.path);
                                        if let Some(op) = picked.kind().operators().first().copied() {
                                            next.op = op;
                                        }
                                        next.value.clear();
                                    },
                                    "{field.label()}"
                                }
                                }
                                }
                            }
                        }
                    }
                }
                MatchNote {
                    total,
                    matched,
                    any_conditions: !conditions.is_empty(),
                    more: loaded.as_ref().is_some_and(|s| s.has_more()),
                }
                match (full_need, current.full_details) {
                    (Some(true), false) => rsx! {
                        Alert { class: "border-warning/50",
                            AlertTitle { "These fields come only from a full read" }
                            AlertDescription { class: "flex flex-col gap-2",
                                p { "The list call does not return them, so the audit would not see them. A full read costs one extra call per resource." }
                                div { Button { size: ButtonSize::Sm, variant: ButtonVariant::Outline, onclick: move |_| form.write().full_details = true, "Read in full" } }
                            }
                        }
                    },
                    (Some(false), true) if !conditions.is_empty() => rsx! {
                        div { class: "flex flex-wrap items-center gap-2 text-xs text-muted-foreground",
                            "The list call already returns every field this rule uses. Skip full reads to save one call per resource."
                            Button { size: ButtonSize::Sm, variant: ButtonVariant::Ghost, class: "h-7 text-xs", onclick: move |_| form.write().full_details = false, "Skip full reads" }
                        }
                    },
                    _ => rsx! {},
                }
            }

            Container {
                title: "Sample resources",
                description: "Click a resource to see its properties and add them as conditions.",
                if loading && loaded.is_none() {
                    Loading { text: "Reading a sample from AWS…" }
                } else if let Some(s) = &loaded {
                    if s.resources().is_empty() {
                        p { class: "text-sm text-muted-foreground",
                            "No {s.resource_type()} in {s.region()}. Try another sample region. "
                            if schema_only.is_empty() { "" } else { "Field names from the type's schema are still suggested." }
                        }
                    } else {
                        TableWrapper { class: "max-h-[420px]",
                            Table {
                                TableHeader {
                                    TableRow {
                                        TableHead { class: "w-24", "Result" }
                                        TableHead { "Resource" }
                                        for col in columns.iter() {
                                            TableHead { key: "{col}", class: "font-mono text-xs", "{field_label(col.as_str())}" }
                                        }
                                    }
                                }
                                TableBody {
                                    for (i, (id, explanation, props)) in explained.iter().enumerate() {
                                        TableRow {
                                            key: "{id}",
                                            class: "cursor-pointer",
                                            onclick: move |_| inspect.set(Some(i)),
                                            TableCell { class: "py-2",
                                                if explanation.matched() {
                                                    Badge { variant: BadgeVariant::Warning, "Finding" }
                                                } else {
                                                    span { class: "text-xs text-muted-foreground", "No match" }
                                                }
                                            }
                                            TableCell { class: "max-w-[260px] truncate py-2 font-mono text-xs", span { title: "{id}", "{id}" } }
                                            for col in columns.iter() {
                                                {
                                                    let values: Vec<String> = col.find(props).into_iter().map(short).collect();
                                                    let text = if values.is_empty() { "—".to_owned() } else { values.join(", ") };
                                                    rsx! {
                                                        TableCell { key: "{col}", class: "max-w-[200px] truncate py-2 font-mono text-xs text-muted-foreground",
                                                            span { title: "{text}", "{text}" }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    p { class: "text-sm text-muted-foreground", "Pick a type above. Hawkins reads a few resources so you can build the rule on real values." }
                }
            }

            Container { title: "Details",
                div { class: "grid grid-cols-1 gap-4 md:grid-cols-2",
                    Field { label: "Name", hint: "Empty uses the sentence above.",
                        Input { placeholder: "{default_name(&sentence)}", value: "{current.name}", oninput: move |e: FormEvent| form.write().name = e.value() }
                    }
                    Field { label: "Note", hint: "Why this is waste, or what to do about it.",
                        Input { value: "{current.note}", oninput: move |e: FormEvent| form.write().note = e.value() }
                    }
                    Field { label: "Show with each finding", hint: "Fields, comma separated. Or use Show in a resource's panel.",
                        Input {
                            class: "font-mono",
                            list: "builder-fields",
                            placeholder: "Size, Tags[Key=Name].Value",
                            value: "{current.show}",
                            oninput: move |e: FormEvent| form.write().show = e.value(),
                        }
                    }
                    div { class: "flex items-start gap-3 pt-6",
                        Switch { checked: current.enabled, aria_label: "Rule is on", on_change: move |on: bool| form.write().enabled = on }
                        div {
                            Label { "Rule is on" }
                            p { class: "text-xs text-muted-foreground", "Off rules are kept but do not run." }
                        }
                    }
                }
            }

            Card {
                CardContent { class: "pt-6",
                    Collapsible {
                        CollapsibleTrigger { class: "text-sm font-medium hover:underline", "Advanced" }
                        CollapsibleContent {
                            div { class: "grid grid-cols-1 gap-4 pt-4 md:grid-cols-2",
                                Field { label: "Regions", hint: "Where the audit looks. Comma separated. Empty means the default regions set on the Audit page.",
                                    Input {
                                        class: "font-mono",
                                        list: "region-hints",
                                        placeholder: "default regions",
                                        value: "{current.regions}",
                                        oninput: move |e: FormEvent| form.write().regions = e.value(),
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
                                            "Many types list only a few properties. A full read gets all of them, one extra call per resource. The sample shows which you need."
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
                                div { class: "flex flex-col gap-1.5",
                                    Label { "Paths" }
                                    p { class: "text-xs text-muted-foreground",
                                        "A field can be typed as a path: Field, Field.Inner, List[0], List[*], Tags[Key=Owner].Value. "
                                        "\"Does not …\" and \"is missing\" checks also pass when the field is absent."
                                    }
                                }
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
            div { class: "flex items-center justify-end gap-2",
                Button { variant: ButtonVariant::Ghost, onclick: move |_| on_cancel.call(()), "Cancel" }
                Button { onclick: save, if create { "Create rule" } else { "Save changes" } }
            }
        }

        Inspector {
            open: inspected.clone(),
            phrases: only_conditions.iter().map(Condition::phrase).collect::<Vec<_>>(),
            kinds: fields.iter().map(|f| (f.path().to_owned(), f.kind())).collect::<BTreeMap<_, _>>(),
            shown: split_list(&current.show),
            on_close: move |()| inspect.set(None),
            on_add: move |(path, op, value): (String, Operator, String)| form.write().add_condition(&path, op, &value),
            on_show: move |path: String| {
                let mut f = form.write();
                let mut list = split_list(&f.show);
                if !list.contains(&path) {
                    list.push(path);
                    f.show = list.join(", ");
                }
            },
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
        datalist { id: "builder-fields",
            for field in fields.iter() {
                option { key: "{field.path()}", value: "{field.path()}", label: "{field.label()} · set in {field.set_in()} of {field.of()}" }
            }
            for name in schema_only {
                option { key: "{name}", value: "{name}", label: "from the schema" }
            }
        }
        datalist { id: "builder-values",
            for (value, count) in draft_values {
                option { key: "{value}", value: "{value}", label: "in {count}" }
            }
        }
    }
}

/// True if a sample (or an error) is shown, so the button refreshes.
fn loaded_is_some(sample: &Resource<Option<Result<Arc<Sample>, Problem>>>) -> bool {
    sample.read().as_ref().is_some_and(Option::is_some)
}

/// "Matches N of M sampled", with a warning when that looks wrong.
#[component]
fn MatchNote(total: usize, matched: usize, any_conditions: bool, more: bool) -> Element {
    if total == 0 {
        return rsx! {};
    }
    let of = if more { format!("{total} sampled (more exist)") } else { format!("{total} sampled") };
    let warning = if !any_conditions {
        Some("No conditions yet, so every resource of this type is a finding.")
    } else if matched == 0 {
        Some("Nothing in the sample matches. Check the values, or try another sample region.")
    } else if matched == total && total > 1 {
        Some("Every sampled resource matches. The rule may be too broad.")
    } else {
        None
    };
    rsx! {
        div { class: "flex flex-wrap items-center gap-2 text-sm",
            if matched > 0 {
                Badge { variant: BadgeVariant::Warning, "Matches {matched} of {of}" }
            } else {
                Badge { variant: BadgeVariant::Secondary, "Matches 0 of {of}" }
            }
            if let Some(text) = warning {
                span { class: "text-xs text-muted-foreground", "{text}" }
            }
        }
    }
}

/// The side panel with one sampled resource: each check's result, then every property with
/// buttons to add it as a condition or show it with findings.
#[component]
fn Inspector(
    open: Option<(String, hawkins_core::Explanation, Value)>,
    phrases: Vec<String>,
    kinds: BTreeMap<String, FieldKind>,
    shown: Vec<String>,
    on_close: EventHandler<()>,
    on_add: EventHandler<(String, Operator, String)>,
    on_show: EventHandler<String>,
) -> Element {
    rsx! {
        Sheet {
            SheetContent { class: "w-[560px] max-w-[92vw]", open: open.is_some(), on_close: move |()| on_close.call(()),
                if let Some((id, explanation, props)) = open {
                    SheetHeader {
                        SheetTitle { class: "selectable break-all font-mono text-sm", "{id}" }
                        SheetDescription {
                            if explanation.matched() { "This resource would be a finding." } else { "This resource would not be a finding." }
                        }
                    }
                    SheetBody { class: "flex min-h-0 flex-col gap-4 overflow-y-auto",
                        if !phrases.is_empty() {
                            div { class: "flex flex-col gap-1.5",
                                span { class: "text-xs text-muted-foreground", "Conditions" }
                                for (i, (phrase, check)) in phrases.iter().zip(explanation.checks()).enumerate() {
                                    div { key: "{i}", class: "flex items-start gap-2 text-sm",
                                        if check.passed() {
                                            Badge { variant: BadgeVariant::Warning, "Pass" }
                                        } else {
                                            Badge { variant: BadgeVariant::Secondary, "Fail" }
                                        }
                                        div { class: "flex min-w-0 flex-col",
                                            span { "{phrase}" }
                                            span { class: "break-all font-mono text-xs text-muted-foreground",
                                                if check.found().is_empty() { "not set" } else { "found: {check.found().join(\", \")}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        PropertyList { resource: props, kinds, shown, on_add, on_show }
                    }
                }
            }
        }
    }
}

#[component]
fn PropertyList(
    resource: Value,
    kinds: BTreeMap<String, FieldKind>,
    shown: Vec<String>,
    on_add: EventHandler<(String, Operator, String)>,
    on_show: EventHandler<String>,
) -> Element {
    let rows: Vec<(String, Option<String>)> = field_values(&resource)
        .into_iter()
        .flat_map(|(path, values)| {
            if values.is_empty() {
                vec![(path, None)]
            } else {
                values.into_iter().map(|v| (path.clone(), Some(v))).collect()
            }
        })
        .collect();
    rsx! {
        div { class: "flex flex-col gap-1.5",
            span { class: "text-xs text-muted-foreground", "Properties ({rows.len()})" }
            if rows.is_empty() {
                p { class: "text-sm text-muted-foreground", "No properties were read for this resource." }
            }
            div { class: "flex flex-col divide-y",
                for (i, (path, value)) in rows.into_iter().enumerate() {
                    {
                        let kind = kinds.get(&path).copied();
                        let (op, text) = condition_for(kind, value.as_deref());
                        let is_shown = shown.contains(&path);
                        let (add_path, show_path) = (path.clone(), path.clone());
                        let label = field_label(&path);
                        rsx! {
                            div { key: "{i}", class: "group flex items-start gap-2 py-1.5",
                                div { class: "flex min-w-0 flex-1 flex-col",
                                    span { class: "break-all font-mono text-xs text-muted-foreground", title: "{path}", "{label}" }
                                    span { class: "selectable break-all font-mono text-xs",
                                        match &value { Some(v) => v.clone(), None => "(empty)".to_owned() }
                                    }
                                }
                                Button {
                                    variant: ButtonVariant::Outline,
                                    size: ButtonSize::Sm,
                                    class: "h-7 text-xs",
                                    title: "Add as a condition",
                                    onclick: move |_| on_add.call((add_path.clone(), op, text.clone())),
                                    "Add"
                                }
                                Button {
                                    variant: ButtonVariant::Ghost,
                                    size: ButtonSize::Sm,
                                    class: "h-7 text-xs",
                                    disabled: is_shown,
                                    title: "Show with each finding",
                                    onclick: move |_| on_show.call(show_path.clone()),
                                    "Show"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(resource_type: &str, list_filter: &str) -> Editing {
        let mut f = Editing::new_rule();
        f.resource_type = resource_type.to_owned();
        f.list_filter = list_filter.to_owned();
        f
    }

    fn profile() -> Option<ProfileName> {
        ProfileName::new("dev").ok()
    }

    #[test]
    fn sample_key_checks_its_inputs() {
        let Ok(key) = sample_key(profile(), &form("AWS::EC2::Volume", ""), "") else { panic!("valid key") };
        assert_eq!(key.region, None);
        assert_eq!(key.list_filter, None);
        let Ok(key) = sample_key(profile(), &form("AWS::EKS::Nodegroup", "{\"ClusterName\": \"prod\"}"), "eu-west-1")
        else {
            panic!("valid key")
        };
        assert_eq!(key.region.as_ref().map(Region::as_str), Some("eu-west-1"));
        assert_eq!(key.list_filter.as_deref(), Some("{\"ClusterName\":\"prod\"}"));
        assert!(sample_key(None, &form("AWS::EC2::Volume", ""), "").is_err());
        assert!(sample_key(profile(), &form("not a type", ""), "").is_err());
        assert!(sample_key(profile(), &form("AWS::EC2::Volume", "[1]"), "").is_err());
        assert!(sample_key(profile(), &form("AWS::EC2::Volume", ""), "US East").is_err());
    }

    #[test]
    fn sampled_values_become_fitting_conditions() {
        assert_eq!(condition_for(Some(FieldKind::Bool), Some("true")), (Operator::IsTrue, String::new()));
        assert_eq!(condition_for(Some(FieldKind::Bool), Some("false")), (Operator::IsFalse, String::new()));
        assert_eq!(condition_for(Some(FieldKind::Text), Some("gp2")), (Operator::Equals, "gp2".to_owned()));
        assert_eq!(condition_for(None, None), (Operator::Empty, String::new()));
        // Every value-taking condition built from a sample is valid.
        for kind in [FieldKind::Text, FieldKind::Number, FieldKind::Date] {
            let (op, value) = condition_for(Some(kind), Some("42"));
            assert!(Condition::new("Size", op, &value).is_ok());
        }
    }

    #[test]
    fn operators_list_the_fitting_ones_first_and_all_once() {
        let options = operator_options(Some(FieldKind::Number));
        assert_eq!(options.first().map(|(slug, _)| slug.as_str()), Some(Operator::GreaterThan.slug()));
        assert_eq!(options.len(), Operator::ALL.len());
        let unique: BTreeSet<&String> = options.iter().map(|(slug, _)| slug).collect();
        assert_eq!(unique.len(), Operator::ALL.len());
    }
}
