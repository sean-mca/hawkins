//! Explore view: the user builds a cost query (dates, step, cost type, group by, filters)
//! and every picked profile runs it.
//!
//! Each Cost Explorer call costs $0.01, so queries run only when the user presses Run
//! (or Refresh), not on every control change.

use std::collections::BTreeSet;

use dioxus::prelude::*;
use hawkins_aws::{Session, fetch_dimension_values, fetch_explore, fetch_tag_keys, fetch_tag_values};
use hawkins_core::export::explore_csv;
use hawkins_core::explore::EMPTY_GROUP;
use hawkins_core::{
    CostMetric, Date, DateRange, Dimension, ExploreQuery, ExploreResult, Filter, FilterField, FilterMode, GroupBy,
    GroupSeries, Month, ProfileName, Step, TagKey, Usd,
};

use crate::chart::{ColumnChart, Period, Series, slot_color};
use crate::shared::{use_publish_csv, Bar, Choice, Loaded, Problem, ProblemView, Stat, Stats, card, percent};
use crate::ui::badge::{Badge, BadgeVariant};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::ui::card::{Card, CardContent};
use crate::ui::input::{Input, InputType};
use crate::ui::label::Label;
use crate::ui::separator::Separator;
use crate::ui::table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow, TableWrapper};
use crate::ui::toggle_group::{ToggleGroup, ToggleGroupItem, ToggleGroupVariant};
use crate::{AppState, Tab};

/// Groups that get their own color. The rest are summed into "Other".
const COLORED_GROUPS: usize = 5;
/// Rows in the group table. The CSV always has every group.
const TABLE_ROWS: usize = 50;
/// Up to this many periods, the table shows one column per period.
const MAX_PERIOD_COLUMNS: usize = 12;
/// Select value meaning "group by a tag".
const TAG_CHOICE: &str = "tag";
/// Select value meaning "no grouping".
const TOTAL_CHOICE: &str = "total";

/// Quick date ranges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Preset {
    Last7Days,
    Last30Days,
    ThisMonth,
    LastMonth,
    Last3Months,
    Last6Months,
    Last12Months,
    YearToDate,
    Custom,
}

impl Preset {
    const ALL: [Self; 9] = [
        Self::Last7Days,
        Self::Last30Days,
        Self::ThisMonth,
        Self::LastMonth,
        Self::Last3Months,
        Self::Last6Months,
        Self::Last12Months,
        Self::YearToDate,
        Self::Custom,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Last7Days => "Last 7 days",
            Self::Last30Days => "Last 30 days",
            Self::ThisMonth => "This month",
            Self::LastMonth => "Last month",
            Self::Last3Months => "Last 3 months",
            Self::Last6Months => "Last 6 months",
            Self::Last12Months => "Last 12 months",
            Self::YearToDate => "Year to date",
            Self::Custom => "Custom",
        }
    }

    const fn key(self) -> &'static str {
        match self {
            Self::Last7Days => "7d",
            Self::Last30Days => "30d",
            Self::ThisMonth => "this-month",
            Self::LastMonth => "last-month",
            Self::Last3Months => "3m",
            Self::Last6Months => "6m",
            Self::Last12Months => "12m",
            Self::YearToDate => "ytd",
            Self::Custom => "custom",
        }
    }

    fn from_key(key: &str) -> Self {
        Self::ALL.into_iter().find(|p| p.key() == key).unwrap_or(Self::Custom)
    }

    /// First and last day, both included. `None` for [`Preset::Custom`].
    fn days(self, today: Date) -> Option<(Date, Date)> {
        let this_month = Month::of(today);
        let months_back = |n: u32| this_month.back(n).ok().map(|m| (m.first_day(), today));
        match self {
            Self::Last7Days => today.minus_days(6).ok().map(|d| (d, today)),
            Self::Last30Days => today.minus_days(29).ok().map(|d| (d, today)),
            Self::ThisMonth => Some((this_month.first_day(), today)),
            Self::LastMonth => {
                let last = this_month.first_day().minus_days(1).ok()?;
                Some((Month::of(last).first_day(), last))
            }
            Self::Last3Months => months_back(2),
            Self::Last6Months => months_back(5),
            Self::Last12Months => months_back(11),
            Self::YearToDate => Date::new(today.year(), 1, 1).ok().map(|d| (d, today)),
            Self::Custom => None,
        }
    }

    /// A sensible step for the range: daily for short ranges.
    const fn step(self) -> Step {
        match self {
            Self::Last7Days | Self::Last30Days | Self::ThisMonth | Self::LastMonth => Step::Daily,
            _ => Step::Monthly,
        }
    }
}

/// Explore form state. Lives in the app, so it survives switching views.
#[derive(Clone, Copy)]
pub(crate) struct ExploreState {
    preset: Signal<Preset>,
    first: Signal<String>,
    last: Signal<String>,
    step: Signal<Step>,
    metric: Signal<CostMetric>,
    /// `total`, `tag`, or a dimension API name.
    group: Signal<String>,
    group_tag: Signal<String>,
    filters: Signal<Vec<Filter>>,
    /// New-filter form: `tag` or a dimension API name.
    new_field: Signal<String>,
    new_tag: Signal<String>,
    new_mode: Signal<FilterMode>,
    new_value: Signal<String>,
    form_error: Signal<Option<String>>,
    /// The query the cards run. `None` until the first Run.
    query: Signal<Option<ExploreQuery>>,
}

impl ExploreState {
    /// Starts at the last 30 days by service, and runs it once.
    pub(crate) fn new() -> Self {
        let today = Date::today_utc().ok();
        let preset = Preset::Last30Days;
        let (first, last) = today.and_then(|t| preset.days(t)).map_or((String::new(), String::new()), |(a, b)| {
            (a.to_string(), b.to_string())
        });
        let mut state = Self {
            preset: Signal::new(preset),
            first: Signal::new(first),
            last: Signal::new(last),
            step: Signal::new(preset.step()),
            metric: Signal::new(CostMetric::Unblended),
            group: Signal::new(Dimension::Service.api_name().to_owned()),
            group_tag: Signal::new(String::new()),
            filters: Signal::new(Vec::new()),
            new_field: Signal::new(Dimension::Service.api_name().to_owned()),
            new_tag: Signal::new(String::new()),
            new_mode: Signal::new(FilterMode::Include),
            new_value: Signal::new(String::new()),
            form_error: Signal::new(None),
            query: Signal::new(None),
        };
        if let Ok(query) = state.build() {
            state.query.set(Some(query));
        }
        state
    }

    /// Builds a query from the form.
    fn build(&self) -> Result<ExploreQuery, String> {
        let today = Date::today_utc().map_err(|e| e.to_string())?;
        let first = Date::parse_iso(self.first.read().trim()).map_err(|_| "Pick a start date.".to_owned())?;
        let last = Date::parse_iso(self.last.read().trim()).map_err(|_| "Pick an end date.".to_owned())?;
        let range = DateRange::new(first, last, today).map_err(|e| e.to_string())?;
        let group = match self.group.read().as_str() {
            TOTAL_CHOICE => GroupBy::Total,
            TAG_CHOICE => GroupBy::Tag(TagKey::new(self.group_tag.read().trim()).map_err(|_| "Type a tag key to group by.".to_owned())?),
            name => {
                let dimension = Dimension::from_api_name(name).ok_or_else(|| format!("unknown dimension {name}"))?;
                GroupBy::dimension(dimension).map_err(|e| e.to_string())?
            }
        };
        ExploreQuery::new(range, *self.step.read(), *self.metric.read(), group, self.filters.read().clone())
            .map_err(|e| e.to_string())
    }

    /// The field picked in the new-filter form.
    fn new_filter_field(&self) -> Result<FilterField, String> {
        match self.new_field.read().as_str() {
            TAG_CHOICE => TagKey::new(self.new_tag.read().trim())
                .map(FilterField::Tag)
                .map_err(|_| "Type a tag key to filter on.".to_owned()),
            name => Dimension::from_api_name(name)
                .map(FilterField::Dimension)
                .ok_or_else(|| format!("unknown dimension {name}")),
        }
    }
}

/// What the value picker should list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Suggest {
    Dimension(Dimension),
    TagKeys,
    TagValues(TagKey),
}

async fn load_explore(profile: ProfileName, query: ExploreQuery) -> Result<Loaded<ExploreResult>, Problem> {
    let session = Session::connect(profile).await?;
    let value = fetch_explore(&session, &query).await?;
    let csv = explore_csv(session.profile(), session.account(), &query, &value);
    Ok(Loaded { account: session.account().clone(), value, csv })
}

/// Values for a picker list, from the first picked profile, over the last 90 days.
async fn load_suggestions(profile: Option<ProfileName>, what: Option<Suggest>) -> Vec<String> {
    let (Some(profile), Some(what)) = (profile, what) else { return Vec::new() };
    let Ok(today) = Date::today_utc() else { return Vec::new() };
    let Ok(range) = DateRange::last_days(90, today) else { return Vec::new() };
    let Ok(session) = Session::connect(profile).await else { return Vec::new() };
    let found = match what {
        Suggest::Dimension(d) => fetch_dimension_values(&session, d, range).await,
        Suggest::TagKeys => fetch_tag_keys(&session, range).await.map(|k| k.iter().map(ToString::to_string).collect()),
        Suggest::TagValues(key) => fetch_tag_values(&session, &key, range).await,
    };
    // Suggestions are a convenience: a failure only means an empty list.
    found.unwrap_or_default()
}

/// The form, then one result card per picked profile.
#[component]
pub(crate) fn ExploreView(picked: Vec<ProfileName>) -> Element {
    let form = use_context::<ExploreState>();
    let first_profile = picked.first().cloned();

    // Tag keys, fetched only once the user picks a tag somewhere.
    let wants_tags = form.group.read().as_str() == TAG_CHOICE || form.new_field.read().as_str() == TAG_CHOICE;
    let profile_for_keys = first_profile.clone();
    let tag_keys = use_resource(use_reactive!(|(wants_tags, profile_for_keys)| {
        load_suggestions(profile_for_keys, wants_tags.then_some(Suggest::TagKeys))
    }));

    // Values for the field in the new-filter form.
    let suggest = match form.new_field.read().as_str() {
        TAG_CHOICE => TagKey::new(form.new_tag.read().trim()).ok().map(Suggest::TagValues),
        name => Dimension::from_api_name(name).map(Suggest::Dimension),
    };
    let profile_for_values = first_profile.clone();
    let values = use_resource(use_reactive!(|(suggest, profile_for_values)| load_suggestions(profile_for_values, suggest)));

    let tag_key_list = tag_keys.read().clone().unwrap_or_default();
    let value_list = values.read().clone().unwrap_or_default();

    rsx! {
        div { class: "flex flex-col gap-4",
            Controls { tag_keys: tag_key_list, values: value_list }
        if form.query.read().is_none() {
            Card { CardContent { class: "py-10 text-center text-muted-foreground", "Set up a query above and press Run." } }
        } else {
            div { class: "flex flex-col gap-4",
                for profile in picked {
                    ExploreCard { key: "e-{profile}", profile }
                }
            }
        }
        }
    }
}

#[component]
fn Controls(tag_keys: Vec<String>, values: Vec<String>) -> Element {
    let mut app = use_context::<AppState>();
    let form = use_context::<ExploreState>();
    let ExploreState {
        mut preset,
        mut first,
        mut last,
        mut step,
        mut metric,
        mut group,
        mut group_tag,
        mut filters,
        mut new_field,
        mut new_tag,
        mut new_mode,
        mut new_value,
        mut form_error,
        mut query,
    } = form;

    let run = move |_| match form.build() {
        Ok(q) => {
            form_error.set(None);
            if query.read().as_ref() == Some(&q) {
                *app.generation.write() += 1;
            } else {
                query.set(Some(q));
            }
        }
        Err(e) => form_error.set(Some(e)),
    };

    let add_filter = move |_| {
        let field = match form.new_filter_field() {
            Ok(f) => f,
            Err(e) => {
                form_error.set(Some(e));
                return;
            }
        };
        let raw = new_value.read().trim().to_owned();
        // For tags, "(none)" or an empty box means "not tagged".
        let value = if matches!(field, FilterField::Tag(_)) && (raw.is_empty() || raw == EMPTY_GROUP) { String::new() } else { raw };
        if value.is_empty() && matches!(field, FilterField::Dimension(_)) {
            form_error.set(Some("Type or pick a value to filter on.".to_owned()));
            return;
        }
        let mode = *new_mode.read();
        let mut list = filters.write();
        let mut merged: BTreeSet<String> = BTreeSet::from([value]);
        if let Some(old) = list.iter().find(|f| f.field() == &field && f.mode() == mode) {
            merged.extend(old.values().iter().cloned());
        }
        match Filter::new(field.clone(), mode, merged) {
            Ok(filter) => {
                list.retain(|f| !(f.field() == &field && f.mode() == mode));
                list.push(filter);
                new_value.set(String::new());
                form_error.set(None);
            }
            Err(e) => form_error.set(Some(e.to_string())),
        }
    };

    let current_group = group.read().clone();
    let current_field = new_field.read().clone();
    let presets: Vec<(String, String)> = Preset::ALL.iter().map(|p| (p.key().to_owned(), p.label().to_owned())).collect();
    let metrics: Vec<(String, String)> = CostMetric::ALL.iter().map(|m| (m.api_name().to_owned(), m.label().to_owned())).collect();
    let mut groups: Vec<(String, String)> = vec![(TOTAL_CHOICE.to_owned(), "Nothing (total)".to_owned())];
    groups.extend(Dimension::ALL.into_iter().filter(|d| d.is_groupable()).map(|d| (d.api_name().to_owned(), d.label().to_owned())));
    groups.push((TAG_CHOICE.to_owned(), "Tag…".to_owned()));
    let mut fields: Vec<(String, String)> = Dimension::ALL.into_iter().map(|d| (d.api_name().to_owned(), d.label().to_owned())).collect();
    fields.push((TAG_CHOICE.to_owned(), "Tag…".to_owned()));
    let modes = vec![("include".to_owned(), "is".to_owned()), ("exclude".to_owned(), "is not".to_owned())];
    let mode_key = if new_mode() == FilterMode::Exclude { "exclude" } else { "include" };

    rsx! {
        Card {
            CardContent { class: "flex flex-col gap-4 pt-6",
                div { class: "flex flex-wrap items-end gap-3",
                    Control { label: "Dates",
                        Choice {
                            value: preset().key().to_owned(),
                            options: presets,
                            on_pick: move |key: String| {
                                let picked = Preset::from_key(&key);
                                preset.set(picked);
                                if let Some((a, b)) = Date::today_utc().ok().and_then(|t| picked.days(t)) {
                                    first.set(a.to_string());
                                    last.set(b.to_string());
                                    step.set(picked.step());
                                }
                            },
                        }
                    }
                    Control { label: "From",
                        Input {
                            class: "w-40",
                            r#type: InputType::Date,
                            value: "{first}",
                            oninput: move |e: FormEvent| {
                                first.set(e.value());
                                preset.set(Preset::Custom);
                            },
                        }
                    }
                    Control { label: "To",
                        Input {
                            class: "w-40",
                            r#type: InputType::Date,
                            value: "{last}",
                            oninput: move |e: FormEvent| {
                                last.set(e.value());
                                preset.set(Preset::Custom);
                            },
                        }
                    }
                    Control { label: "Step",
                        ToggleGroup { variant: ToggleGroupVariant::Outline, spacing: 0,
                            for s in Step::ALL {
                                ToggleGroupItem { key: "{s.api_name()}", title: s.label(), pressed: step() == s, onclick: move |_| step.set(s), "{s.label()}" }
                            }
                        }
                    }
                    Control { label: "Cost type",
                        Choice {
                            value: metric().api_name().to_owned(),
                            options: metrics,
                            on_pick: move |key: String| {
                                if let Some(m) = CostMetric::from_api_name(&key) {
                                    metric.set(m);
                                }
                            },
                        }
                    }
                }
                div { class: "flex flex-wrap items-end gap-3",
                    Control { label: "Group by",
                        Choice { value: current_group.clone(), options: groups, class: "w-52", on_pick: move |key: String| group.set(key) }
                    }
                    if current_group == TAG_CHOICE {
                        Control { label: "Tag key",
                            Input { class: "w-44", list: "tag-keys", placeholder: "team", value: "{group_tag}", oninput: move |e: FormEvent| group_tag.set(e.value()) }
                        }
                    }
                    div { class: "flex-1" }
                    Button { class: "min-w-24", onclick: run, "Run" }
                }
                Separator {}
                div { class: "flex flex-wrap items-end gap-3",
                    Control { label: "Filter",
                        Choice {
                            value: current_field.clone(),
                            options: fields,
                            class: "w-52",
                            on_pick: move |key: String| {
                                new_field.set(key);
                                new_value.set(String::new());
                            },
                        }
                    }
                    if current_field == TAG_CHOICE {
                        Control { label: "Tag key",
                            Input { class: "w-44", list: "tag-keys", placeholder: "team", value: "{new_tag}", oninput: move |e: FormEvent| new_tag.set(e.value()) }
                        }
                    }
                    Control { label: "Match",
                        Choice {
                            value: mode_key.to_owned(),
                            options: modes,
                            class: "w-28",
                            on_pick: move |key: String| new_mode.set(if key == "exclude" { FilterMode::Exclude } else { FilterMode::Include }),
                        }
                    }
                    div { class: "flex min-w-48 flex-1 flex-col gap-1.5",
                        Label { "Value" }
                        Input {
                            list: "filter-values",
                            placeholder: if current_field == TAG_CHOICE { "empty = not tagged" } else { "type or pick" },
                            value: "{new_value}",
                            oninput: move |e: FormEvent| new_value.set(e.value()),
                        }
                    }
                    Button { variant: ButtonVariant::Outline, onclick: add_filter, "Add filter" }
                }
                if !filters.read().is_empty() {
                    div { class: "flex flex-wrap items-center gap-1.5",
                        for filter in filters.read().iter().cloned() {
                            Badge { key: "{filter}", variant: BadgeVariant::Secondary, class: "gap-1 pr-1",
                                "{filter}"
                                button {
                                    r#type: "button",
                                    class: "rounded px-1 text-muted-foreground hover:bg-accent hover:text-foreground",
                                    title: "Remove filter",
                                    onclick: move |_| filters.write().retain(|f| f != &filter),
                                    "×"
                                }
                            }
                        }
                        Button { variant: ButtonVariant::Link, size: ButtonSize::Sm, onclick: move |_| filters.write().clear(), "Clear all" }
                    }
                }
                if let Some(error) = form_error() {
                    p { class: "text-xs text-destructive", "{error}" }
                }
                p { class: "text-xs text-muted-foreground",
                    "Each run is one Cost Explorer request per profile ($0.01 each). "
                    "Tags appear only after you turn them on as cost allocation tags in Billing."
                }
                datalist { id: "tag-keys",
                    for key in tag_keys {
                        option { value: "{key}" }
                    }
                }
                datalist { id: "filter-values",
                    for value in values {
                        option { value: "{value}" }
                    }
                }
            }
        }
    }
}

/// A small label above a control.
#[component]
fn Control(label: String, children: Element) -> Element {
    rsx! {
        div { class: "flex flex-col gap-1.5",
            Label { "{label}" }
            {children}
        }
    }
}

#[component]
fn ExploreCard(profile: ProfileName) -> Element {
    let app = use_context::<AppState>();
    let form = use_context::<ExploreState>();
    let name = profile.clone();
    let data = use_resource(move || {
        let profile = profile.clone();
        let _generation = (app.generation)();
        let query = (form.query)();
        async move {
            match query {
                Some(q) => load_explore(profile, q).await,
                None => Err(Problem::input("No query yet.")),
            }
        }
    });
    use_publish_csv(Tab::Explore.slug(), name.clone(), data);
    let query = form.query.read().clone();
    let guard = data.read();
    match query {
        Some(q) => card(&name, Tab::Explore.slug(), (*guard).as_ref(), |r| explore_body(&q, r)),
        None => rsx! { ProblemView { problem: Problem::input("No query yet.") } },
    }
}

/// Top groups get a color slot in fixed order; the rest sum into "Other".
fn chart_series(result: &ExploreResult) -> Vec<Series> {
    let mut out: Vec<Series> = result
        .groups()
        .iter()
        .take(COLORED_GROUPS)
        .enumerate()
        .map(|(i, g)| Series { name: g.key().to_owned(), color: slot_color(Some(i)), values: g.amounts().to_vec() })
        .collect();
    let rest: Vec<&GroupSeries> = result.groups().iter().skip(COLORED_GROUPS).collect();
    if !rest.is_empty() {
        let values = (0..result.periods().len())
            .map(|p| {
                rest.iter()
                    .filter_map(|g| g.amounts().get(p))
                    .fold(Usd::ZERO, |sum, a| sum.checked_add(*a).unwrap_or(sum))
            })
            .collect();
        out.push(Series { name: "Other".to_owned(), color: slot_color(None), values });
    }
    out
}

/// Short label for a period start.
fn period_label(day: Date, step: Step) -> String {
    match step {
        Step::Monthly => Month::of(day).label(),
        _ => format!("{:02}-{:02}", day.month(), day.day()),
    }
}

/// Full label for a period start, for the tooltip.
fn period_title(day: Date, step: Step) -> String {
    match step {
        Step::Monthly => Month::of(day).label(),
        _ => day.to_string(),
    }
}

fn explore_body(query: &ExploreQuery, result: &ExploreResult) -> Element {
    let periods = result.periods();
    let series = chart_series(result);
    let count = i64::try_from(periods.len()).unwrap_or(1).max(1);
    let average = Usd::from_micros(result.total().micros() / count);
    let step = query.step();
    let show_columns = periods.len() <= MAX_PERIOD_COLUMNS && periods.len() > 1;
    let has_negative = result.period_totals().iter().any(|t| t.is_negative());
    let top = result.groups().first();

    rsx! {
        Stats {
            Stat { label: "Total".to_owned(), value: result.total().to_string(), note: Some(query.range().to_string()) }
            Stat { label: format!("Average per {}", if step == Step::Daily { "day" } else { "month" }), value: average.to_string(), note: None }
            Stat { label: "Groups".to_owned(), value: result.groups().len().to_string(), note: Some(query.group_by().to_string()) }
            if let Some(top) = top {
                Stat { label: "Largest".to_owned(), value: top.total().to_string(), note: Some(top.key().to_owned()) }
            }
        }
        if !query.filters().is_empty() {
            div { class: "flex flex-wrap items-center gap-1.5",
                span { class: "text-xs text-muted-foreground", "Filters:" }
                for f in query.filters() {
                    Badge { key: "{f}", variant: BadgeVariant::Outline, "{f}" }
                }
            }
        }
        if periods.is_empty() {
            p { class: "text-muted-foreground", "No cost data for this query." }
        } else {
            ColumnChart {
                label: "Cost per period, by {query.group_by()}",
                periods: periods.iter().map(|d| Period { tick: period_label(*d, step), title: period_title(*d, step) }).collect::<Vec<_>>(),
                series,
            }
            if has_negative {
                p { class: "text-xs text-muted-foreground", "Some periods total below zero (credits or refunds). Bars show positive costs only." }
            }
            TableWrapper {
                Table {
                    TableHeader {
                        TableRow {
                            TableHead { "{query.group_by()}" }
                            if show_columns {
                                for day in periods {
                                    TableHead { class: "text-right", "{period_label(*day, step)}" }
                                }
                            }
                            TableHead { class: "text-right", "Total" }
                            TableHead { class: "w-[18%]", "Share" }
                        }
                    }
                    TableBody {
                        for (i, group) in result.groups().iter().take(TABLE_ROWS).enumerate() {
                            TableRow {
                                TableCell { class: "max-w-[320px]",
                                    div { class: "flex items-center gap-2",
                                        span { class: if i < COLORED_GROUPS { format!("size-2.5 shrink-0 rounded-[2px] bg-chart-{}", i + 1) } else { "size-2.5 shrink-0 rounded-[2px] bg-chart-other".to_owned() } }
                                        span { class: "truncate", "{group.key()}" }
                                    }
                                }
                                if show_columns {
                                    for amount in group.amounts() {
                                        TableCell { class: "text-right tabular-nums text-muted-foreground", "{amount}" }
                                    }
                                }
                                TableCell { class: "text-right tabular-nums", "{group.total()}" }
                                TableCell { Bar { width: percent(group.total(), result.total()) } }
                            }
                        }
                    }
                }
            }
            if result.groups().len() > TABLE_ROWS {
                p { class: "text-xs text-muted-foreground", "Showing top {TABLE_ROWS} of {result.groups().len()} groups. Export CSV for all of them." }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_month_preset_covers_the_whole_month() {
        let Ok(today) = Date::new(2026, 3, 14) else { panic!("date valid") };
        let Some((a, b)) = Preset::LastMonth.days(today) else { panic!("preset has days") };
        assert_eq!((a.to_string(), b.to_string()), ("2026-02-01".to_owned(), "2026-02-28".to_owned()));
    }

    #[test]
    fn month_presets_start_on_the_first() {
        let Ok(today) = Date::new(2026, 12, 14) else { panic!("date valid") };
        let Some((a, b)) = Preset::Last3Months.days(today) else { panic!("preset has days") };
        assert_eq!((a.to_string(), b), ("2026-10-01".to_owned(), today));
        let Some((ytd, _)) = Preset::YearToDate.days(today) else { panic!("preset has days") };
        assert_eq!(ytd.to_string(), "2026-01-01");
        assert!(Preset::Custom.days(today).is_none());
    }
}
