//! Audit: every resource that matches one of the user's rules, across all picked profiles,
//! in one table. Filter by rule, profile, region, or type; click a row to see all of the
//! resource's properties.

use dioxus::prelude::*;
use hawkins_aws::{Session, fetch_audit};
use hawkins_core::export::audit_csv;
use std::collections::BTreeSet;

use hawkins_core::{AuditConfig, AuditRegions, AuditReport, Date, Finding, ProfileName, Region, Settings};

use crate::feed::{BatchRef, ProfileErrors, Refresh, SkeletonRows, snapshot};
use crate::nav::{Page, PageHeader};
use crate::shared::{Choice, Container, ExportCsv, Loaded, Problem, Stat, Stats};
use crate::ui::alert::{Alert, AlertDescription, AlertTitle};
use crate::ui::badge::{Badge, BadgeVariant};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::ui::card::{Card, CardContent};
use crate::ui::collapsible::{Collapsible, CollapsibleContent, CollapsibleTrigger};
use crate::ui::multi_select::{MultiSelect, MultiSelectContent, MultiSelectGroup, MultiSelectOption, MultiSelectTrigger};
use crate::ui::empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle};
use crate::ui::sheet::{Sheet, SheetBody, SheetContent, SheetDescription, SheetHeader, SheetTitle};
use crate::ui::table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow, TableWrapper};
use crate::{AppState, Feeds, store};

/// Rows shown in the findings table. The CSV always has every finding.
const TABLE_ROWS: usize = 300;

pub(crate) async fn load_audit(
    profile: ProfileName,
    config: AuditConfig,
    regions: AuditRegions,
) -> Result<Loaded<AuditReport>, Problem> {
    let session = Session::connect(profile).await?;
    let value = fetch_audit(&session, Date::today_utc()?, &config, &regions).await?;
    let csv = audit_csv(session.profile(), session.account(), &value);
    Ok(Loaded { account: session.account().clone(), value, csv })
}

/// A column the findings table can be filtered on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AuditField {
    Rule,
    Profile,
    Region,
    Type,
}

impl AuditField {
    const ALL: [Self; 4] = [Self::Rule, Self::Profile, Self::Region, Self::Type];

    const fn label(self) -> &'static str {
        match self {
            Self::Rule => "Rule",
            Self::Profile => "Profile",
            Self::Region => "Region",
            Self::Type => "Type",
        }
    }

    const fn key(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Profile => "profile",
            Self::Region => "region",
            Self::Type => "type",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.key() == key)
    }

    /// The finding's value in this column. For rules, the rule ID (shown by name).
    fn of(self, profile: &ProfileName, finding: &Finding) -> String {
        match self {
            Self::Rule => finding.rule().to_string(),
            Self::Profile => profile.to_string(),
            Self::Region => finding.region().to_string(),
            Self::Type => finding.resource_type().to_string(),
        }
    }
}

/// One filter token: "Region is not us-east-1".
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct AuditFilter {
    field: AuditField,
    negate: bool,
    value: String,
    /// What the user sees, such as a rule's name instead of its ID.
    shown: String,
}

impl AuditFilter {
    /// Only findings of one rule. Used by the rule page's "Open in Audit".
    pub(crate) fn rule(id: &str, name: &str) -> Self {
        Self { field: AuditField::Rule, negate: false, value: id.to_owned(), shown: name.to_owned() }
    }

    fn passes(&self, profile: &ProfileName, finding: &Finding) -> bool {
        (self.field.of(profile, finding) == self.value) != self.negate
    }
}

/// Filters on the same field are joined with "or" (for "is") or "and" (for "is not");
/// different fields must all pass.
fn passes(filters: &[AuditFilter], profile: &ProfileName, finding: &Finding) -> bool {
    AuditField::ALL.into_iter().all(|field| {
        let is: Vec<&AuditFilter> = filters.iter().filter(|f| f.field == field && !f.negate).collect();
        let not: Vec<&AuditFilter> = filters.iter().filter(|f| f.field == field && f.negate).collect();
        (is.is_empty() || is.iter().any(|f| f.passes(profile, finding))) && not.iter().all(|f| f.passes(profile, finding))
    })
}

#[component]
pub(crate) fn AuditPage() -> Element {
    let state = use_context::<AppState>();
    let feeds = use_context::<Feeds>();
    let (batch, busy) = snapshot(&feeds.audit);
    let picked = state.picked();
    let config = state.audit_config.read().clone();
    let on = config.enabled().count();

    rsx! {
        PageHeader {
            title: "Audit",
            description: "Resources that match your audit rules ({on} on).",
            actions: rsx! {
                RegionPicker {}
                if on > 0 { Refresh { at: batch.as_ref().map(|b| b.at.clone()), busy } }
                Button { variant: ButtonVariant::Outline, size: ButtonSize::Sm, onclick: move |_| state.go(Page::Rules), "Manage rules" }
            },
        }
        if on == 0 {
            Card {
                CardContent {
                    Empty {
                        EmptyHeader {
                            EmptyTitle { if config.rules().is_empty() { "No audit rules yet" } else { "No audit rules are on" } }
                            EmptyDescription {
                                "Hawkins checks only what you ask for. A rule picks any AWS resource type and the "
                                "property values that count as waste."
                            }
                        }
                        EmptyContent { class: "flex-row justify-center gap-2",
                            Button { onclick: move |_| state.go(Page::RuleCreate(None)), "Create rule" }
                            Button { variant: ButtonVariant::Outline, onclick: move |_| state.go(Page::Rules), "Open Audit rules" }
                        }
                    }
                }
            }
        } else {
            match batch {
                None => rsx! { Container { title: "Findings", SkeletonRows {} } },
                Some(batch) => rsx! { Findings { batch: BatchRef(batch), profiles: picked } },
            }
        }
    }
}

#[component]
fn Findings(batch: BatchRef<AuditReport>, profiles: Vec<ProfileName>) -> Element {
    let state = use_context::<AppState>();
    let mut filters = state.audit_filters;
    let mut selected = use_signal(|| None::<(ProfileName, Finding)>);
    let batch = batch.0;
    let failed = batch.failed();
    let loaded: Vec<(&ProfileName, &AuditReport)> = batch.loaded().map(|(p, l)| (p, &l.value)).collect();
    let parts: Vec<String> = batch.csv_parts().into_iter().map(str::to_owned).collect();
    let several = profiles.len() > 1;

    let all: Vec<(&ProfileName, &Finding)> = loaded.iter().flat_map(|(p, r)| r.findings().iter().map(move |f| (*p, f))).collect();
    let active = filters.read().clone();
    let shown: Vec<(&ProfileName, &Finding)> = all.iter().copied().filter(|(p, f)| passes(&active, p, f)).collect();
    let checked: u64 = loaded.iter().map(|(_, r)| r.resources_checked()).sum();
    let rules_run = loaded.iter().flat_map(|(_, r)| r.rules_run().iter()).collect::<std::collections::BTreeSet<_>>().len();
    let errors: Vec<(&ProfileName, &hawkins_core::ScanError)> =
        loaded.iter().flat_map(|(p, r)| r.errors().iter().map(move |e| (*p, e))).collect();
    let refused: Vec<String> = loaded
        .iter()
        .filter(|(_, r)| !r.refused_regions().is_empty())
        .map(|(p, r)| {
            let names: Vec<&str> = r.refused_regions().iter().map(Region::as_str).collect();
            if several { format!("{p}: {}", names.join(", ")) } else { names.join(", ") }
        })
        .collect();

    // Values offered by the filter form, from the findings themselves.
    let mut values: Vec<(AuditField, String, String)> = Vec::new();
    for (p, f) in &all {
        for field in AuditField::ALL {
            let value = field.of(p, f);
            let label = if field == AuditField::Rule { f.rule_name().to_owned() } else { value.clone() };
            if !values.iter().any(|(k, v, _)| *k == field && *v == value) {
                values.push((field, value, label));
            }
        }
    }
    values.sort();

    let total = all.len();
    let count = shown.len();
    let open = selected();

    rsx! {
        ProfileErrors { failed }
        if !refused.is_empty() {
            Alert { class: "mb-4",
                AlertTitle { "Some regions were skipped: AWS denied access there" }
                AlertDescription {
                    p { class: "text-sm",
                        "This is normal when your organization blocks regions you do not use. "
                        "To stop checking them, pick other regions at the top of this page."
                    }
                    for line in refused {
                        p { class: "selectable font-mono text-xs", "{line}" }
                    }
                }
            }
        }
        if !errors.is_empty() {
            Alert { class: "mb-4 border-warning/50",
                AlertTitle { "{errors.len()} parts of the audit failed, so some resources were not checked" }
                AlertDescription {
                    Collapsible {
                        CollapsibleTrigger { class: "text-sm hover:underline", "Show what failed" }
                        CollapsibleContent {
                            div { class: "flex flex-col gap-1 pt-1",
                                for (profile, error) in errors {
                                    p { class: "selectable text-xs",
                                        span { class: "font-mono text-foreground",
                                            "{profile}"
                                            if let Some(rule) = error.rule() { " · {rule}" }
                                            if let Some(region) = error.region() { " · {region}" }
                                            ": "
                                        }
                                        "{error.message()}"
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        div { class: "flex flex-col gap-4",
            Stats {
                Stat { label: "Findings".to_owned(), value: total.to_string(), note: None }
                Stat { label: "Rules run".to_owned(), value: rules_run.to_string(), note: None }
                Stat { label: "Resources checked".to_owned(), value: checked.to_string(), note: None }
            }
            Container {
                title: "Findings",
                description: if active.is_empty() { format!("{total} resources") } else { format!("{count} of {total} resources match the filters") },
                actions: rsx! { ExportCsv { view: "audit", profiles: profiles.clone(), parts } },
                if total > 0 {
                    FilterForm { values }
                }
                if !active.is_empty() {
                    div { class: "flex flex-wrap items-center gap-1.5",
                        for filter in active.iter().cloned() {
                            {
                                let remove = filter.clone();
                                rsx! {
                                    Badge { key: "{filter.field.key()}/{filter.negate}/{filter.value}", variant: BadgeVariant::Secondary, class: "gap-1 pr-1",
                                        "{filter.field.label()} "
                                        span { class: "font-semibold", if filter.negate { "is not" } else { "is" } }
                                        " {filter.shown}"
                                        button {
                                            r#type: "button",
                                            class: "rounded px-1 text-muted-foreground hover:bg-accent hover:text-foreground",
                                            title: "Remove filter",
                                            onclick: move |_| filters.write().retain(|f| f != &remove),
                                            "×"
                                        }
                                    }
                                }
                            }
                        }
                        Button { variant: ButtonVariant::Link, size: ButtonSize::Sm, onclick: move |_| filters.write().clear(), "Clear filters" }
                    }
                }
                if total == 0 {
                    Empty {
                        EmptyHeader {
                            EmptyTitle { "No findings" }
                            EmptyDescription { "No resource matched any rule that is on." }
                        }
                    }
                } else if count == 0 {
                    Empty {
                        EmptyHeader {
                            EmptyTitle { "No matches" }
                            EmptyDescription { "No finding passes these filters." }
                        }
                        EmptyContent {
                            Button { variant: ButtonVariant::Outline, onclick: move |_| filters.write().clear(), "Clear filters" }
                        }
                    }
                } else {
                    TableWrapper { class: "max-h-[32rem]",
                        Table {
                            TableHeader {
                                TableRow {
                                    TableHead { "Rule" }
                                    if several { TableHead { "Profile" } }
                                    TableHead { "Region" }
                                    TableHead { "Type" }
                                    TableHead { "Resource" }
                                    TableHead { "Details" }
                                }
                            }
                            TableBody {
                                for (i, (profile, finding)) in shown.iter().take(TABLE_ROWS).enumerate() {
                                    {
                                        let pick = ((*profile).clone(), (*finding).clone());
                                        let is_open = open.as_ref().is_some_and(|(p, f)| p == *profile && f == *finding);
                                        rsx! {
                                            TableRow {
                                                key: "{i}",
                                                class: "cursor-pointer",
                                                data_state: if is_open { "selected" } else { "" },
                                                onclick: move |_| selected.set(Some(pick.clone())),
                                                TableCell { class: "py-2", "{finding.rule_name()}" }
                                                if several { TableCell { class: "py-2 text-muted-foreground", "{profile}" } }
                                                TableCell { class: "py-2 font-mono text-xs", "{finding.region()}" }
                                                TableCell { class: "py-2 font-mono text-xs text-muted-foreground", "{finding.resource_type()}" }
                                                TableCell { class: "max-w-[280px] truncate py-2 font-mono text-xs", span { title: "{finding.resource_id()}", "{finding.resource_id()}" } }
                                                TableCell { class: "max-w-[320px] truncate py-2 text-muted-foreground", span { title: "{finding.detail()}", "{finding.detail()}" } }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if count > TABLE_ROWS {
                        p { class: "text-xs text-muted-foreground", "Showing {TABLE_ROWS} of {count}. Add filters, or Export CSV for all of them." }
                    }
                    p { class: "text-xs text-muted-foreground", "Click a row to see all of the resource's properties." }
                }
            }
        }
        Details { open, on_close: move |()| selected.set(None) }
    }
}

/// The add-filter form: field, is / is not, value.
#[component]
fn FilterForm(values: Vec<(AuditField, String, String)>) -> Element {
    let state = use_context::<AppState>();
    let mut filters = state.audit_filters;
    let mut field = use_signal(|| AuditField::Rule);
    let mut negate = use_signal(|| false);
    let current = field();
    let options: Vec<(String, String)> =
        values.iter().filter(|(f, _, _)| *f == current).map(|(_, v, l)| (v.clone(), l.clone())).collect();
    let first_value = options.first().map(|(v, _)| v.clone()).unwrap_or_default();
    let mut value = use_signal(String::new);
    // Keep the picked value valid for the picked field.
    let picked = if options.iter().any(|(v, _)| *v == value()) { value() } else { first_value };
    let shown = options.iter().find(|(v, _)| *v == picked).map(|(_, l)| l.clone()).unwrap_or_default();
    let fields: Vec<(String, String)> = AuditField::ALL.iter().map(|f| (f.key().to_owned(), f.label().to_owned())).collect();
    let modes = vec![("is".to_owned(), "is".to_owned()), ("not".to_owned(), "is not".to_owned())];

    rsx! {
        div { class: "flex flex-wrap items-center gap-2",
            Choice {
                value: current.key().to_owned(),
                options: fields,
                class: "w-32",
                on_pick: move |key: String| {
                    if let Some(f) = AuditField::from_key(&key) {
                        field.set(f);
                        value.set(String::new());
                    }
                },
            }
            Choice {
                value: if negate() { "not" } else { "is" },
                options: modes,
                class: "w-28",
                on_pick: move |key: String| negate.set(key == "not"),
            }
            Choice { value: picked.clone(), options, class: "w-72", on_pick: move |v: String| value.set(v) }
            Button {
                variant: ButtonVariant::Outline,
                size: ButtonSize::Sm,
                disabled: picked.is_empty(),
                onclick: move |_| {
                    let next = AuditFilter { field: current, negate: negate(), value: picked.clone(), shown: shown.clone() };
                    let mut list = filters.write();
                    if !list.contains(&next) {
                        list.push(next);
                    }
                },
                "Add filter"
            }
        }
    }
}

/// The side panel with one finding's properties.
#[component]
fn Details(open: Option<(ProfileName, Finding)>, on_close: EventHandler<()>) -> Element {
    rsx! {
        Sheet {
            SheetContent { class: "w-[480px] max-w-[90vw]", open: open.is_some(), on_close: move |()| on_close.call(()),
                if let Some((profile, finding)) = open {
                    SheetHeader {
                        SheetTitle { class: "selectable break-all font-mono text-sm", "{finding.resource_id()}" }
                        SheetDescription { "{finding.resource_type()} · {finding.region()} · {profile}" }
                    }
                    SheetBody { class: "flex min-h-0 flex-col gap-4 overflow-y-auto",
                        div { class: "flex flex-col gap-1",
                            span { class: "text-xs text-muted-foreground", "Rule" }
                            span { "{finding.rule_name()}" }
                        }
                        if !finding.detail().is_empty() {
                            div { class: "flex flex-col gap-1",
                                span { class: "text-xs text-muted-foreground", "Details" }
                                span { class: "selectable font-mono text-xs", "{finding.detail()}" }
                            }
                        }
                        div { class: "flex flex-col gap-1",
                            span { class: "text-xs text-muted-foreground", "Properties ({finding.properties().len()})" }
                            if finding.properties().is_empty() {
                                p { class: "text-sm text-muted-foreground",
                                    "No properties were read. Turn on \"Read each resource in full\" on the rule to see them."
                                }
                            } else {
                                dl { class: "selectable grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-x-3 gap-y-1.5 text-xs",
                                    for (i, (path, value)) in finding.properties().iter().enumerate() {
                                        div { key: "{i}", class: "contents",
                                            dt { class: "break-all font-mono text-muted-foreground", "{path}" }
                                            dd { class: "break-all font-mono", "{value}" }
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
}

/// Region codes offered in the picker. Chosen regions not in this list are shown too.
const REGION_CODES: [&str; 33] = [
    "us-east-1",
    "us-east-2",
    "us-west-1",
    "us-west-2",
    "ca-central-1",
    "ca-west-1",
    "mx-central-1",
    "sa-east-1",
    "eu-west-1",
    "eu-west-2",
    "eu-west-3",
    "eu-central-1",
    "eu-central-2",
    "eu-north-1",
    "eu-south-1",
    "eu-south-2",
    "af-south-1",
    "me-south-1",
    "me-central-1",
    "il-central-1",
    "ap-south-1",
    "ap-south-2",
    "ap-east-1",
    "ap-northeast-1",
    "ap-northeast-2",
    "ap-northeast-3",
    "ap-southeast-1",
    "ap-southeast-2",
    "ap-southeast-3",
    "ap-southeast-4",
    "ap-southeast-5",
    "ap-southeast-7",
    "us-gov-west-1",
];

const MODE_PROFILE: &str = "profile";
const MODE_ALL: &str = "all";
const MODE_CHOSEN: &str = "chosen";

/// Saves the audit region setting and applies it. A bad settings file is moved to `.bak`
/// first, so it is never overwritten.
fn save_regions(mut state: AppState, regions: AuditRegions) {
    if *state.settings.read().audit_regions() == regions {
        return;
    }
    let mut moved = None;
    if matches!(store::load::<Settings>(store::SETTINGS), Err(store::StoreError::Parse { .. })) {
        match store::set_aside(store::SETTINGS) {
            Ok(path) => moved = Some(path),
            Err(e) => return state.error(store::describe(&e)),
        }
    }
    let settings = Settings::new(regions);
    match store::save(store::SETTINGS, &settings) {
        Ok(_) => {
            if let Some(path) = moved {
                state.success(format!("The old settings file could not be read. It was moved to {}.", path.display()));
            }
            state.settings.set(settings);
        }
        Err(e) => state.error(store::describe(&e)),
    }
}

/// Where rules with no regions of their own look: each profile's region, every enabled
/// region, or a chosen list. Saved in `settings.json`.
#[component]
fn RegionPicker() -> Element {
    let state = use_context::<AppState>();
    let current = state.settings.read().audit_regions().clone();
    let mut mode = use_signal(|| current.mode().to_owned());
    let chosen = use_signal(|| current.regions().iter().map(|r| r.as_str().to_owned()).collect::<BTreeSet<String>>());

    // Save the chosen list as it changes. An empty list is not saved.
    use_effect(move || {
        let picked = chosen.read().clone();
        if mode.read().as_str() != MODE_CHOSEN {
            return;
        }
        let regions: BTreeSet<Region> = picked.iter().filter_map(|r| Region::new(r).ok()).collect();
        if let Ok(value) = AuditRegions::chosen(regions) {
            save_regions(state, value);
        }
    });

    let options = vec![
        (MODE_PROFILE.to_owned(), "Profile's region".to_owned()),
        (MODE_ALL.to_owned(), "All enabled regions".to_owned()),
        (MODE_CHOSEN.to_owned(), "Chosen regions".to_owned()),
    ];
    let mut codes: BTreeSet<String> = REGION_CODES.iter().map(|c| (*c).to_owned()).collect();
    codes.extend(chosen.read().iter().cloned());
    let picked: Vec<String> = chosen.read().iter().cloned().collect();
    let summary = match picked.as_slice() {
        [] => "Pick regions".to_owned(),
        [one] => one.clone(),
        [one, rest @ ..] => format!("{one} +{}", rest.len()),
    };
    let is_chosen = mode() == MODE_CHOSEN;

    rsx! {
        div { class: "flex items-center gap-2",
            title: "Where rules with no regions of their own look",
            span { class: "text-xs text-muted-foreground", "Regions" }
            Choice {
                value: mode(),
                options,
                class: "w-44",
                on_pick: move |key: String| {
                    match key.as_str() {
                        MODE_PROFILE => save_regions(state, AuditRegions::ProfileDefault),
                        MODE_ALL => save_regions(state, AuditRegions::AllEnabled),
                        _ => {}
                    }
                    // For "Chosen regions", the effect saves once a region is picked.
                    mode.set(key);
                },
            }
            if is_chosen {
                MultiSelect { values: chosen,
                    MultiSelectTrigger { class: "w-40",
                        span { class: "truncate", title: "{picked.join(\", \")}", "{summary}" }
                    }
                    MultiSelectContent { class: "w-48",
                        MultiSelectGroup {
                            for code in codes {
                                MultiSelectOption { key: "{code}", value: code.clone(), class: "px-2 py-1.5 font-mono text-xs", "{code}" }
                            }
                        }
                    }
                }
            }
        }
    }
}
