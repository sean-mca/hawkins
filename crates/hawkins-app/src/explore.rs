//! Explore: the user builds a cost query (dates, step, cost type, group by, filters), runs it
//! on every picked profile, and can save it under a name.
//!
//! Each Cost Explorer call costs $0.01, so queries run only on Run, Refresh, opening a saved
//! query, or a click on the Overview page; never on a control change.
//! Saved queries live in `queries.json` (see [`crate::store`]).

use std::collections::BTreeSet;

use dioxus::prelude::*;
use hawkins_aws::{Session, fetch_dimension_values, fetch_explore, fetch_tag_keys, fetch_tag_values};
use hawkins_core::explore::EMPTY_GROUP;
use hawkins_core::export::explore_csv;
use hawkins_core::{
    CostMetric, Date, DateRange, Dimension, ExploreQuery, ExploreResult, Filter, FilterField, FilterMode, GroupBy,
    GroupSeries, Month, Preset, ProfileName, QueryBook, QueryForm, SavedQuery, Step, TagKey, Usd,
};

use crate::chart::{ColumnChart, Period, Series, slot_color};
use crate::feed::{BatchRef, ProfileErrors, Refresh, SkeletonRows, snapshot};
use crate::nav::PageHeader;
use crate::shared::{
    ALL_PROFILES, Bar, Choice, Container, ExportCsv, Loaded, Problem, ProfilePick, Stat, Stats, percent,
    profile_matches,
};
use crate::store;
use crate::ui::alert::{Alert, AlertDescription, AlertTitle, AlertVariant};
use crate::ui::alert_dialog::{
    AlertDialog, AlertDialogAction, AlertDialogClose, AlertDialogContent, AlertDialogDescription, AlertDialogFooter,
    AlertDialogHeader, AlertDialogTitle,
};
use crate::ui::badge::{Badge, BadgeVariant};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::ui::checkbox::Checkbox;
use crate::ui::dialog::{
    Dialog, DialogAction, DialogBody, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader,
    DialogTitle,
};
use crate::ui::empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle};
use crate::ui::input::{Input, InputType};
use crate::ui::label::Label;
use crate::ui::separator::Separator;
use crate::ui::table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow, TableWrapper};
use crate::ui::toggle_group::{ToggleGroup, ToggleGroupItem, ToggleGroupVariant};
use crate::{AppState, Feeds};

/// Groups that get their own color. The rest are summed into "Other".
const COLORED_GROUPS: usize = 5;
/// Rows in the group table. The CSV always has every group.
const TABLE_ROWS: usize = 50;
/// Up to this many periods, the table shows one column per period.
const MAX_PERIOD_COLUMNS: usize = 12;
/// Select value meaning "group by a tag" or "filter on a tag".
const TAG_CHOICE: &str = "tag";
/// Select value meaning "no grouping".
const TOTAL_CHOICE: &str = "total";
/// Select value meaning "no saved query open".
const NO_SAVED: &str = "";

/// One profile's run: the query and what it returned.
pub(crate) struct ExploreRun {
    query: ExploreQuery,
    result: ExploreResult,
}

pub(crate) async fn load_explore(profile: ProfileName, query: ExploreQuery) -> Result<Loaded<ExploreRun>, Problem> {
    let session = Session::connect(profile).await?;
    let result = fetch_explore(&session, &query).await?;
    let csv = explore_csv(session.profile(), session.account(), &query, &result);
    Ok(Loaded { account: session.account().clone(), value: ExploreRun { query, result }, csv })
}

/// Explore form state. Lives in the app, so it survives moving between pages.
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
    /// The query the page runs. `None` until the first run.
    query: Signal<Option<ExploreQuery>>,
    /// Saved queries.
    book: Signal<QueryBook>,
    /// Why the saved queries could not be read, if they could not.
    book_problem: Signal<Option<String>>,
    /// The saved query open in the form, if any.
    open: Signal<Option<String>>,
}

impl ExploreState {
    /// Opens the default saved query if there is one, else the last 30 days by service, and
    /// queues it to run when the page opens.
    pub(crate) fn new() -> Self {
        let (book, problem) = match store::load::<QueryBook>(store::QUERIES) {
            Ok(book) => (book, None),
            Err(e) => (QueryBook::default(), Some(store::describe(&e))),
        };
        let start = book.default_query().cloned();
        let mut state = Self {
            preset: Signal::new(Preset::Last30Days),
            first: Signal::new(String::new()),
            last: Signal::new(String::new()),
            step: Signal::new(Step::Daily),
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
            book: Signal::new(book),
            book_problem: Signal::new(problem),
            open: Signal::new(None),
        };
        match start {
            Some(saved) => {
                state.apply(saved.form());
                state.open.set(Some(saved.name().to_owned()));
            }
            None => state.set_preset(Preset::Last30Days),
        }
        state.queue();
        state
    }

    /// The query to run, read by the Explore feed.
    pub(crate) fn query(&self) -> Option<ExploreQuery> {
        self.query.read().clone()
    }

    /// Picks a date preset and fills in its dates and step.
    fn set_preset(&mut self, preset: Preset) {
        self.preset.set(preset);
        if let Some((a, b)) = Date::today_utc().ok().and_then(|t| preset.days(t)) {
            self.first.set(a.to_string());
            self.last.set(b.to_string());
            self.step.set(preset.step());
        }
    }

    /// Fills the form from a saved or built form.
    fn apply(&mut self, form: &QueryForm) {
        self.preset.set(form.preset());
        if let Some((a, b)) = Date::today_utc().ok().and_then(|t| form.days(t)) {
            self.first.set(a.to_string());
            self.last.set(b.to_string());
        }
        self.step.set(form.step());
        self.metric.set(form.metric());
        match form.group_by() {
            GroupBy::Total => self.group.set(TOTAL_CHOICE.to_owned()),
            GroupBy::Dimension(d) => self.group.set(d.api_name().to_owned()),
            GroupBy::Tag(key) => {
                self.group.set(TAG_CHOICE.to_owned());
                self.group_tag.set(key.to_string());
            }
        }
        self.filters.set(form.filters().to_vec());
        self.form_error.set(None);
    }

    /// The form as a [`QueryForm`].
    fn form(&self) -> Result<QueryForm, String> {
        let preset = *self.preset.read();
        let custom = if preset == Preset::Custom {
            let first = Date::parse_iso(self.first.read().trim()).map_err(|_| "Pick a start date.".to_owned())?;
            let last = Date::parse_iso(self.last.read().trim()).map_err(|_| "Pick an end date.".to_owned())?;
            Some((first, last))
        } else {
            None
        };
        let group = match self.group.read().as_str() {
            TOTAL_CHOICE => GroupBy::Total,
            TAG_CHOICE => {
                GroupBy::Tag(TagKey::new(self.group_tag.read().trim()).map_err(|_| "Type a tag key to group by.".to_owned())?)
            }
            name => {
                let dimension = Dimension::from_api_name(name).ok_or_else(|| format!("unknown dimension {name}"))?;
                GroupBy::dimension(dimension).map_err(|e| e.to_string())?
            }
        };
        QueryForm::new(preset, custom, *self.step.read(), *self.metric.read(), group, self.filters.read().clone())
            .map_err(|e| e.to_string())
    }

    /// Builds the query from the form and makes it the one to run. Returns `false` (and
    /// shows why) if the form is not valid.
    fn queue(&mut self) -> bool {
        let built = self.form().and_then(|f| {
            let today = Date::today_utc().map_err(|e| e.to_string())?;
            f.to_query(today).map_err(|e| e.to_string())
        });
        match built {
            Ok(q) => {
                self.form_error.set(None);
                if self.query.peek().as_ref() != Some(&q) {
                    self.query.set(Some(q));
                }
                true
            }
            Err(e) => {
                self.form_error.set(Some(e));
                false
            }
        }
    }

    /// True if a saved query is open and the form no longer matches it.
    fn unsaved(&self) -> bool {
        let open = self.open.read();
        let Some(name) = open.as_deref() else { return false };
        let book = self.book.read();
        let saved = book.get(name).map(SavedQuery::form);
        saved != self.form().ok().as_ref()
    }

    /// One month by day and service. Used by the Overview chart.
    pub(crate) fn drill_month(mut self, month: Month) {
        let Ok(today) = Date::today_utc() else { return };
        let first = month.first_day();
        let end = first.plus_days(u64::from(month.days()).saturating_sub(1)).unwrap_or(today);
        self.preset.set(Preset::Custom);
        self.first.set(first.to_string());
        self.last.set(end.min(today).to_string());
        self.step.set(Step::Daily);
        self.group.set(Dimension::Service.api_name().to_owned());
        self.filters.set(Vec::new());
        self.open.set(None);
        self.queue();
    }

    /// One service's last 30 days by usage type. Used by the Overview table.
    pub(crate) fn drill_service(mut self, service: &str) {
        self.set_preset(Preset::Last30Days);
        self.group.set(Dimension::UsageType.api_name().to_owned());
        let filter =
            Filter::new(FilterField::Dimension(Dimension::Service), FilterMode::Include, BTreeSet::from([service.to_owned()]));
        self.filters.set(filter.into_iter().collect());
        self.open.set(None);
        self.queue();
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

    /// Saves `book` to disk, then makes it current.
    fn commit(mut self, book: QueryBook) -> Result<(), String> {
        store::save(store::QUERIES, &book).map_err(|e| store::describe(&e))?;
        self.book.set(book);
        self.book_problem.set(None);
        Ok(())
    }
}

/// What the value picker should list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Suggest {
    Dimension(Dimension),
    TagKeys,
    TagValues(TagKey),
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

#[component]
pub(crate) fn ExplorePage() -> Element {
    let state = use_context::<AppState>();
    let feeds = use_context::<Feeds>();
    let form = use_context::<ExploreState>();
    let (batch, busy) = snapshot(&feeds.explore);
    let picked = state.picked();
    let open = form.open.read().clone();
    let description = match &open {
        Some(name) => format!("Saved query: {name}"),
        None => "Build a cost query. Each run costs $0.01 per profile.".to_owned(),
    };
    let has_query = form.query.read().is_some();

    rsx! {
        PageHeader {
            title: "Explore",
            description,
            actions: rsx! { Refresh { at: batch.as_ref().map(|b| b.at.clone()), busy } },
        }
        div { class: "flex flex-col gap-4",
            if let Some(problem) = form.book_problem.read().clone() {
                BadBook { problem }
            }
            QueryPanel { profiles: picked.clone() }
            if !has_query {
                Container { title: "Results",
                    Empty {
                        EmptyHeader {
                            EmptyTitle { "No query run yet" }
                            EmptyDescription { "Set up a query above and press Run." }
                        }
                    }
                }
            } else {
                match batch {
                    None => rsx! { Container { title: "Results", SkeletonRows {} } },
                    Some(batch) => rsx! { Results { batch: BatchRef(batch), profiles: picked } },
                }
            }
        }
    }
}

/// Shown when `queries.json` could not be read.
#[component]
fn BadBook(problem: String) -> Element {
    let state = use_context::<AppState>();
    let mut form = use_context::<ExploreState>();
    rsx! {
        Alert { variant: AlertVariant::Destructive,
            AlertTitle { "Your saved queries could not be read" }
            AlertDescription { class: "flex flex-col gap-2",
                p { class: "selectable break-words", "{problem}" }
                p { "Hawkins will not overwrite the file on its own." }
                div {
                    Button {
                        variant: ButtonVariant::Outline,
                        size: ButtonSize::Sm,
                        onclick: move |_| match store::set_aside(store::QUERIES) {
                            Ok(path) => {
                                form.book_problem.set(None);
                                form.book.set(QueryBook::default());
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

/// The saved-query bar and the query form.
#[component]
fn QueryPanel(profiles: Vec<ProfileName>) -> Element {
    let form = use_context::<ExploreState>();
    let first_profile = profiles.first().cloned();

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
    let profile_for_values = first_profile;
    let values = use_resource(use_reactive!(|(suggest, profile_for_values)| load_suggestions(profile_for_values, suggest)));

    let tag_key_list = tag_keys.read().clone().unwrap_or_default();
    let value_list = values.read().clone().unwrap_or_default();

    rsx! {
        Container { title: "Query",
            SavedBar {}
            Separator {}
            Controls { tag_keys: tag_key_list, values: value_list }
        }
    }
}

/// Open, save, set default, and delete saved queries.
#[component]
fn SavedBar() -> Element {
    let state = use_context::<AppState>();
    let mut form = use_context::<ExploreState>();
    let mut save_as = use_signal(|| false);
    let mut confirm_delete = use_signal(|| false);
    let book = form.book.read().clone();
    let open = form.open.read().clone();
    let unsaved = form.unsaved();
    let is_default = open.is_some() && book.default_name() == open.as_deref();

    let mut options = vec![(NO_SAVED.to_owned(), "Not saved".to_owned())];
    options.extend(book.queries().iter().map(|q| {
        let label = if book.default_name() == Some(q.name()) { format!("{} (opens first)", q.name()) } else { q.name().to_owned() };
        (q.name().to_owned(), label)
    }));

    let update = move |_| {
        let Some(name) = form.open.read().clone() else { return };
        let result = form
            .form()
            .and_then(|f| SavedQuery::new(&name, f).map_err(|e| e.to_string()))
            .and_then(|q| form.book.read().with_query(q).map_err(|e| e.to_string()))
            .and_then(|b| form.commit(b));
        match result {
            Ok(()) => state.success(format!("Saved {name}.")),
            Err(e) => state.error(format!("Not saved: {e}")),
        }
    };

    let toggle_default = move |_| {
        let Some(name) = form.open.read().clone() else { return };
        let next = if is_default { None } else { Some(name.as_str()) };
        let result = form.book.read().with_default(next).map_err(|e| e.to_string()).and_then(|b| form.commit(b));
        match result {
            Ok(()) if is_default => state.success(format!("{name} no longer opens first.")),
            Ok(()) => state.success(format!("{name} now opens first.")),
            Err(e) => state.error(format!("Not saved: {e}")),
        }
    };

    rsx! {
        div { class: "flex flex-wrap items-end gap-3",
            Control { label: "Saved query",
                Choice {
                    value: open.clone().unwrap_or_default(),
                    options,
                    class: "w-64",
                    on_pick: move |name: String| {
                        if name == NO_SAVED {
                            form.open.set(None);
                            return;
                        }
                        let saved = form.book.read().get(&name).cloned();
                        if let Some(saved) = saved {
                            form.apply(saved.form());
                            form.open.set(Some(name));
                            form.queue();
                        }
                    },
                }
            }
            if unsaved {
                Badge { variant: BadgeVariant::Warning, class: "mb-2", "Unsaved changes" }
            }
            div { class: "flex-1" }
            if open.is_some() {
                Button { variant: ButtonVariant::Outline, size: ButtonSize::Sm, disabled: !unsaved, onclick: update, "Save" }
            }
            Button { variant: ButtonVariant::Outline, size: ButtonSize::Sm, onclick: move |_| save_as.set(true),
                if open.is_some() { "Save as new" } else { "Save" }
            }
            if open.is_some() {
                Button { variant: ButtonVariant::Ghost, size: ButtonSize::Sm, onclick: toggle_default,
                    if is_default { "Don't open first" } else { "Open first" }
                }
                Button { variant: ButtonVariant::Ghost, size: ButtonSize::Sm, class: "text-destructive", onclick: move |_| confirm_delete.set(true), "Delete" }
            }
        }
        SaveAsDialog { open: save_as(), on_close: move |()| save_as.set(false) }
        AlertDialog {
            AlertDialogContent { class: "max-w-md", open: confirm_delete(), on_close: move |()| confirm_delete.set(false),
                AlertDialogHeader {
                    AlertDialogTitle { "Delete saved query?" }
                    AlertDialogDescription {
                        "{open.clone().unwrap_or_default()} will be deleted. The form keeps its current settings."
                    }
                }
                AlertDialogFooter { class: "mt-6",
                    AlertDialogClose { onclick: move |_| confirm_delete.set(false), "Cancel" }
                    AlertDialogAction {
                        class: "bg-destructive text-white hover:bg-destructive/90",
                        onclick: move |_| {
                            confirm_delete.set(false);
                            let Some(name) = form.open.read().clone() else { return };
                            let next = form.book.read().without(&name);
                            match form.commit(next) {
                                Ok(()) => {
                                    form.open.set(None);
                                    state.success(format!("Deleted {name}."));
                                }
                                Err(e) => state.error(format!("Not deleted: {e}")),
                            }
                        },
                        "Delete"
                    }
                }
            }
        }
    }
}

/// Asks for a name and saves the form as a new query.
#[component]
fn SaveAsDialog(open: bool, on_close: EventHandler<()>) -> Element {
    let state = use_context::<AppState>();
    let mut form = use_context::<ExploreState>();
    let mut name = use_signal(String::new);
    let mut first = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);

    let mut save = move || {
        let wanted = name.read().trim().to_owned();
        if form.book.read().get(&wanted).is_some() {
            error.set(Some(format!("There is already a query named {wanted}. Pick another name.")));
            return;
        }
        let result = form
            .form()
            .and_then(|f| SavedQuery::new(&wanted, f).map_err(|e| e.to_string()))
            .and_then(|q| form.book.read().with_query(q).map_err(|e| e.to_string()))
            .and_then(|b| if first() { b.with_default(Some(&wanted)).map_err(|e| e.to_string()) } else { Ok(b) })
            .and_then(|b| form.commit(b));
        match result {
            Ok(()) => {
                form.open.set(Some(wanted.clone()));
                name.set(String::new());
                first.set(false);
                error.set(None);
                on_close.call(());
                state.success(format!("Saved {wanted}."));
            }
            Err(e) => error.set(Some(e)),
        }
    };

    rsx! {
        Dialog {
            DialogContent { class: "max-w-md", open, on_close: move |()| on_close.call(()),
                DialogHeader {
                    DialogTitle { "Save query" }
                    DialogDescription { "Saves the dates, step, cost type, grouping, and filters. Preset dates stay relative." }
                }
                DialogBody { class: "flex flex-col gap-4",
                    div { class: "flex flex-col gap-1.5",
                        Label { "Name" }
                        Input { placeholder: "EC2 by usage type", value: "{name}", oninput: move |e: FormEvent| name.set(e.value()) }
                    }
                    label { class: "flex items-center gap-2 text-sm",
                        Checkbox { checked: first(), aria_label: "Open this query first", on_change: move |on: bool| first.set(on) }
                        "Open this query first when Hawkins starts"
                    }
                    if let Some(e) = error() {
                        p { class: "selectable text-xs text-destructive", "{e}" }
                    }
                }
                DialogFooter {
                    DialogClose { onclick: move |_| on_close.call(()), "Cancel" }
                    DialogAction { onclick: move |_| save(), "Save" }
                }
            }
        }
    }
}

#[component]
fn Controls(tag_keys: Vec<String>, values: Vec<String>) -> Element {
    let mut app = use_context::<AppState>();
    let mut form = use_context::<ExploreState>();
    let ExploreState {
        preset,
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
        query,
        ..
    } = form;
    let mut preset = preset;

    let run = move |_| {
        let before = query.peek().clone();
        if form.queue() && *query.peek() == before {
            // Same query again: run it anyway.
            *app.generation.write() += 1;
        }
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
        div { class: "flex flex-wrap items-end gap-3",
            Control { label: "Dates",
                Choice {
                    value: preset().key().to_owned(),
                    options: presets,
                    on_pick: move |key: String| {
                        if let Some(picked) = Preset::from_key(&key) {
                            form.set_preset(picked);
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
                    FilterChip { key: "{filter}", filter }
                }
                Button { variant: ButtonVariant::Link, size: ButtonSize::Sm, onclick: move |_| filters.write().clear(), "Clear filters" }
            }
        }
        if let Some(error) = form_error() {
            p { class: "text-xs text-destructive", "{error}" }
        }
        p { class: "text-xs text-muted-foreground",
            "Changes apply when you press Run. Each run is one Cost Explorer request per profile ($0.01 each). "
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

/// A filter token: "Service is EC2". Click "is" to flip it to "is not"; × removes it.
#[component]
fn FilterChip(filter: Filter) -> Element {
    let form = use_context::<ExploreState>();
    let mut filters = form.filters;
    let flipped_mode = if filter.mode() == FilterMode::Include { FilterMode::Exclude } else { FilterMode::Include };
    let (flip, remove) = (filter.clone(), filter.clone());
    let values = filter.values().iter().map(|v| if v.is_empty() { EMPTY_GROUP } else { v.as_str() }).collect::<Vec<_>>().join(" or ");
    rsx! {
        Badge { variant: BadgeVariant::Secondary, class: "gap-1 pr-1",
            span { "{filter.field()}" }
            button {
                r#type: "button",
                class: "rounded px-1 font-semibold hover:bg-accent",
                title: "Switch to \"{flipped_mode.label()}\"",
                onclick: move |_| {
                    let Ok(next) = Filter::new(flip.field().clone(), flipped_mode, flip.values().clone()) else { return };
                    let mut list = filters.write();
                    list.retain(|f| f != &flip);
                    // A filter on the same field and mode already exists: merge values into it.
                    if let Some(i) = list.iter().position(|f| f.field() == next.field() && f.mode() == next.mode()) {
                        let mut merged = next.values().clone();
                        if let Some(old) = list.get(i) {
                            merged.extend(old.values().iter().cloned());
                        }
                        if let Ok(joined) = Filter::new(next.field().clone(), next.mode(), merged) {
                            list.retain(|f| !(f.field() == joined.field() && f.mode() == joined.mode()));
                            list.push(joined);
                        }
                    } else {
                        list.push(next);
                    }
                },
                "{filter.mode().label()}"
            }
            span { class: "max-w-80 truncate", title: "{values}", "{values}" }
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

/// The results of every profile: one chart of the sum, one table with a Profile column.
#[component]
fn Results(batch: BatchRef<ExploreRun>, profiles: Vec<ProfileName>) -> Element {
    let pick = use_signal(|| ALL_PROFILES.to_owned());
    let picked = pick();
    let batch = batch.0;
    let failed = batch.failed();
    let several = profiles.len() > 1;
    let loaded: Vec<(&ProfileName, &Loaded<ExploreRun>)> = batch.loaded().filter(|(p, _)| profile_matches(&picked, p)).collect();
    let parts: Vec<String> = batch.csv_parts().into_iter().map(str::to_owned).collect();
    let Some(query) = batch.loaded().next().map(|(_, l)| l.value.query.clone()) else {
        return rsx! { ProfileErrors { failed } };
    };
    let combined = ExploreResult::combined(loaded.iter().map(|(_, l)| &l.value.result));

    rsx! {
        ProfileErrors { failed }
        Container {
            title: "Results",
            description: "{query.range()} · {query.step().label()} · {query.metric().label()} · by {query.group_by()}",
            actions: rsx! {
                if several {
                    ProfilePick { profiles: profiles.clone(), value: pick }
                }
                ExportCsv { view: "explore", profiles: profiles.clone(), parts }
            },
            match combined {
                Err(e) => rsx! { p { class: "text-destructive", "Could not add up the profiles: {e}" } },
                Ok(sum) => rsx! { ResultBody { query, sum, rows: table_rows(&loaded), show_profile: several && picked == ALL_PROFILES } },
            }
        }
    }
}

/// One table row: a profile's group.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GroupRow {
    profile: ProfileName,
    group: GroupSeries,
}

/// Every profile's groups, largest first.
fn table_rows(loaded: &[(&ProfileName, &Loaded<ExploreRun>)]) -> Vec<GroupRow> {
    let mut rows: Vec<GroupRow> = loaded
        .iter()
        .flat_map(|(p, l)| l.value.result.groups().iter().map(|g| GroupRow { profile: (*p).clone(), group: g.clone() }))
        .collect();
    rows.sort_by(|a, b| {
        b.group.total().cmp(&a.group.total()).then_with(|| a.group.key().cmp(b.group.key())).then_with(|| a.profile.cmp(&b.profile))
    });
    rows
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

#[component]
fn ResultBody(query: ExploreQuery, sum: ExploreResult, rows: Vec<GroupRow>, show_profile: bool) -> Element {
    let periods = sum.periods().to_vec();
    let series = chart_series(&sum);
    let count = i64::try_from(periods.len()).unwrap_or(1).max(1);
    let average = Usd::from_micros(sum.total().micros() / count);
    let step = query.step();
    let has_negative = sum.period_totals().iter().any(|t| t.is_negative());
    let top = sum.groups().first().cloned();
    // A group's color follows its rank in the summed result, like the chart.
    let colored: Vec<String> = sum.groups().iter().take(COLORED_GROUPS).map(|g| g.key().to_owned()).collect();

    rsx! {
        Stats {
            Stat { label: "Total".to_owned(), value: sum.total().to_string(), note: Some(query.range().to_string()) }
            Stat { label: format!("Average per {}", if step == Step::Daily { "day" } else { "month" }), value: average.to_string(), note: None }
            Stat { label: "Groups".to_owned(), value: sum.groups().len().to_string(), note: Some(query.group_by().to_string()) }
            if let Some(top) = top {
                Stat { label: "Largest".to_owned(), value: top.total().to_string(), note: Some(top.key().to_owned()) }
            }
        }
        if periods.is_empty() {
            Empty {
                EmptyHeader {
                    EmptyTitle { "No cost data" }
                    EmptyDescription { "Nothing matched these dates and filters. Try a longer range or fewer filters." }
                }
            }
        } else {
            ColumnChart {
                label: "Cost per period, by {query.group_by()}",
                periods: periods.iter().map(|d| Period { tick: period_label(*d, step), title: period_title(*d, step) }).collect::<Vec<_>>(),
                series,
            }
            if has_negative {
                p { class: "text-xs text-muted-foreground", "Some periods total below zero (credits or refunds). Bars show positive costs only." }
            }
            GroupTable { periods, step, rows, colored, total: sum.total(), group_label: query.group_by().to_string(), show_profile }
        }
    }
}

#[component]
fn GroupTable(
    periods: Vec<Date>,
    step: Step,
    rows: Vec<GroupRow>,
    colored: Vec<String>,
    total: Usd,
    group_label: String,
    show_profile: bool,
) -> Element {
    let show_columns = periods.len() <= MAX_PERIOD_COLUMNS && periods.len() > 1;
    let count = rows.len();
    rsx! {
        TableWrapper {
            Table {
                TableHeader {
                    TableRow {
                        TableHead { "{group_label}" }
                        if show_profile { TableHead { "Profile" } }
                        if show_columns {
                            for day in periods.iter() {
                                TableHead { class: "text-right", "{period_label(*day, step)}" }
                            }
                        }
                        TableHead { class: "text-right", "Total" }
                        TableHead { class: "w-[18%]", "Share" }
                    }
                }
                TableBody {
                    for row in rows.into_iter().take(TABLE_ROWS) {
                        {
                            let swatch = colored.iter().position(|k| k == row.group.key()).map_or_else(
                                || "size-2.5 shrink-0 rounded-[2px] bg-chart-other".to_owned(),
                                |i| format!("size-2.5 shrink-0 rounded-[2px] bg-chart-{}", i + 1),
                            );
                            rsx! {
                                TableRow { key: "{row.profile}/{row.group.key()}",
                                    TableCell { class: "max-w-[320px] py-2",
                                        div { class: "flex items-center gap-2",
                                            span { class: "{swatch}" }
                                            span { class: "truncate", title: "{row.group.key()}", "{row.group.key()}" }
                                        }
                                    }
                                    if show_profile { TableCell { class: "py-2 text-muted-foreground", "{row.profile}" } }
                                    if show_columns {
                                        for amount in row.group.amounts().iter() {
                                            TableCell { class: "py-2 text-right tabular-nums text-muted-foreground", "{amount}" }
                                        }
                                    }
                                    TableCell { class: "py-2 text-right tabular-nums", "{row.group.total()}" }
                                    TableCell { class: "py-2", Bar { width: percent(row.group.total(), total) } }
                                }
                            }
                        }
                    }
                }
            }
        }
        if count > TABLE_ROWS {
            p { class: "text-xs text-muted-foreground", "Showing the top {TABLE_ROWS} of {count} rows. Export CSV for all of them." }
        }
    }
}
