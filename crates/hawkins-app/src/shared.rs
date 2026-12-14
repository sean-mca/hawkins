//! Pieces every view shares: load errors, card frames, CSV export, stats, and number helpers.
//! Built from the rust-ui components in [`crate::ui`].

use std::path::PathBuf;

use dioxus::prelude::*;
use hawkins_aws::FetchError;
use hawkins_core::{AccountId, CalendarError, Date, ProfileName, Usd, format_permille};

use crate::export;
use crate::ui::alert::{Alert, AlertDescription, AlertTitle, AlertVariant};
use crate::ui::badge::{Badge, BadgeVariant};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::ui::card::{Card, CardAction, CardContent, CardHeader, CardTitle};
use crate::ui::spinner::Spinner;

/// A load failure, ready to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    pub(crate) message: String,
    pub(crate) hint: Option<String>,
    pub(crate) retryable: bool,
}

impl Problem {
    pub(crate) fn from_ref(e: &FetchError) -> Self {
        Self { hint: e.hint(), retryable: e.is_retryable(), message: e.to_string() }
    }

    /// A problem the user caused (bad input), never retryable.
    pub(crate) fn input(message: impl Into<String>) -> Self {
        Self { message: message.into(), hint: None, retryable: false }
    }
}

impl From<FetchError> for Problem {
    fn from(e: FetchError) -> Self {
        Self::from_ref(&e)
    }
}

impl From<CalendarError> for Problem {
    fn from(e: CalendarError) -> Self {
        Self::input(e.to_string())
    }
}

/// Data for one profile plus the account it came from, and the same data as CSV.
pub(crate) struct Loaded<T> {
    pub(crate) account: AccountId,
    pub(crate) value: T,
    /// Built once per load, so the export button has nothing to compute.
    pub(crate) csv: String,
}

/// CSV ready to save from a loaded card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CsvExport {
    pub(crate) view: &'static str,
    pub(crate) body: String,
}

/// Keeps this card's CSV in [`AppState::exports`] while it is loaded, so the page's
/// "Export all" button can join every profile into one file. A card that is loading or
/// failed has no entry.
pub(crate) fn use_publish_csv<T: 'static>(
    view: &'static str,
    profile: ProfileName,
    data: Resource<Result<Loaded<T>, Problem>>,
) {
    let mut exports = use_context::<crate::AppState>().exports;
    use_effect(move || {
        let csv = match &*data.read() {
            Some(Ok(loaded)) => Some(loaded.csv.clone()),
            _ => None,
        };
        let key = (view, profile.clone());
        let mut map = exports.write();
        match csv {
            Some(csv) => {
                map.insert(key, csv);
            }
            None => {
                map.remove(&key);
            }
        }
    });
}

/// Renders a card for a per-profile load: header with account and export, then the body.
pub(crate) fn card<T>(
    profile: &ProfileName,
    view: &'static str,
    data: Option<&Result<Loaded<T>, Problem>>,
    body: impl FnOnce(&T) -> Element,
) -> Element {
    let (account, export, content) = match data {
        None => (None, None, rsx! { Loading {} }),
        Some(Err(problem)) => (None, None, rsx! { ProblemView { problem: problem.clone() } }),
        Some(Ok(loaded)) => (
            Some(loaded.account.clone()),
            Some(CsvExport { view, body: loaded.csv.clone() }),
            body(&loaded.value),
        ),
    };
    rsx! {
        Card {
            CardHeader { class: "flex flex-row items-center justify-between gap-3",
                CardTitle { class: "text-base", "{profile}" }
                CardAction { class: "flex items-center gap-2",
                    if let Some(account) = account {
                        Badge { variant: BadgeVariant::Outline, class: "font-mono selectable", "{account}" }
                    }
                    if let Some(export) = export {
                        ExportButton { name: profile.to_string(), export }
                    }
                }
            }
            CardContent { class: "flex flex-col gap-4", {content} }
        }
    }
}

/// Saves a CSV and shows where it went. `name` goes in the file name.
#[component]
pub(crate) fn ExportButton(
    name: String,
    export: CsvExport,
    #[props(into, default = "Export CSV".to_owned())] text: String,
    #[props(into, optional)] title: Option<String>,
) -> Element {
    let mut status = use_signal(|| None::<Result<PathBuf, String>>);
    let save = move |_| {
        let result = Date::today_utc()
            .map_err(|e| e.to_string())
            .and_then(|today| export::save_csv(export.view, &name, today, &export.body).map_err(|e| e.to_string()));
        status.set(Some(result));
    };
    rsx! {
        match status() {
            None => rsx! {},
            Some(Ok(path)) => rsx! {
                Button {
                    variant: ButtonVariant::Link,
                    size: ButtonSize::Sm,
                    title: "{path.display()}",
                    onclick: move |_| export::reveal_in_finder(&path),
                    "Saved. Show in Finder"
                }
            },
            Some(Err(e)) => rsx! { span { class: "text-xs text-destructive selectable", "{e}" } },
        }
        Button { variant: ButtonVariant::Outline, size: ButtonSize::Sm, title, onclick: save, "{text}" }
    }
}

#[component]
pub(crate) fn Loading(#[props(into, default = "Loading from AWS…".to_owned())] text: String) -> Element {
    rsx! {
        div { class: "flex items-center gap-2 py-2 text-muted-foreground",
            Spinner { class: "size-4" }
            span { "{text}" }
        }
    }
}

#[component]
pub(crate) fn ProblemView(problem: Problem) -> Element {
    rsx! {
        Alert { variant: AlertVariant::Destructive,
            AlertTitle { if problem.retryable { "Network or AWS problem" } else { "Could not load" } }
            AlertDescription { class: "flex flex-col gap-2",
                p { class: "selectable break-words", "{problem.message}" }
                if let Some(hint) = problem.hint {
                    code { class: "rounded-md bg-muted px-2 py-1 font-mono text-xs text-foreground", "{hint}" }
                }
                if problem.retryable {
                    p { class: "text-muted-foreground", "Press Refresh to try again." }
                }
            }
        }
    }
}

/// A shadcn-style stat tile: a label and a large number.
#[component]
pub(crate) fn Stat(label: String, value: String, note: Option<String>) -> Element {
    rsx! {
        div { class: "flex flex-col gap-1 rounded-xl border bg-card p-4 shadow-xs",
            div { class: "text-sm text-muted-foreground", "{label}" }
            div { class: "text-2xl font-semibold tabular-nums", "{value}" }
            if let Some(note) = note {
                div { class: "truncate text-xs text-muted-foreground", title: "{note}", "{note}" }
            }
        }
    }
}

/// A row of [`Stat`] tiles that wraps to fit.
#[component]
pub(crate) fn Stats(children: Element) -> Element {
    rsx! { div { class: "grid grid-cols-[repeat(auto-fit,minmax(150px,1fr))] gap-3", {children} } }
}

/// A thin bar showing `width` percent (0 to 100).
#[component]
pub(crate) fn Bar(width: i64, #[props(default = false)] over: bool) -> Element {
    let fill = if over { "bg-destructive" } else { "bg-primary" };
    rsx! {
        div { class: "h-2 w-full overflow-hidden rounded-full bg-primary/20",
            div { class: "h-full rounded-full {fill}", style: "width: {width}%" }
        }
    }
}

pub(crate) fn change_text(from: Usd, to: Usd) -> String {
    Usd::change_permille(from, to).map_or_else(|| "new".to_owned(), format_permille)
}

/// Text color for a change: red when cost went up, green when down.
pub(crate) fn change_class(from: Usd, to: Usd) -> &'static str {
    match to.cmp(&from) {
        std::cmp::Ordering::Greater => "text-destructive",
        std::cmp::Ordering::Less => "text-success",
        std::cmp::Ordering::Equal => "text-muted-foreground",
    }
}

/// Width or height in percent (0 to 100) for `part` of `whole`.
pub(crate) fn percent(part: Usd, whole: Usd) -> i64 {
    Usd::share_permille(part, whole).map_or(0, |p| (p / 10).clamp(0, 100))
}

/// A rust-ui [`Select`](crate::ui::select::Select) over `(key, label)` options. Shows the
/// label of `value` and calls `on_pick` with the picked key. It remounts when `value`
/// changes, so the shown choice always matches the state.
#[component]
pub(crate) fn Choice(
    value: String,
    options: Vec<(String, String)>,
    on_pick: EventHandler<String>,
    #[props(into, default = "w-44".to_owned())] class: String,
) -> Element {
    use crate::ui::select::{Select, SelectContent, SelectGroup, SelectOption, SelectTrigger, SelectValue};

    let shown = options.iter().find(|(k, _)| *k == value).map(|(_, l)| l.clone());
    let lookup = options.clone();
    rsx! {
        Select {
            key: "{value}",
            class: "{class}",
            default_value: shown,
            on_change: move |label: Option<String>| {
                if let Some(key) = label.and_then(|l| lookup.iter().find(|(_, x)| *x == l).map(|(k, _)| k.clone())) {
                    on_pick.call(key);
                }
            },
            SelectTrigger { class: "w-full", SelectValue { placeholder: "Pick one" } }
            SelectContent { class: "min-w-full w-max max-w-80",
                SelectGroup {
                    for (key, label) in options {
                        SelectOption { key: "{key}", value: "{label}", "{label}" }
                    }
                }
            }
        }
    }
}
