//! Pieces every page shares: load errors, containers, CSV export, stats, and number helpers.
//! Built from the rust-ui components in [`crate::ui`].

use dioxus::prelude::*;
use hawkins_aws::FetchError;
use hawkins_core::{AccountId, CalendarError, Date, ProfileName, Usd, format_permille};

use crate::nav::FlashKind;

use crate::export;
use crate::ui::alert::{Alert, AlertDescription, AlertTitle, AlertVariant};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::ui::card::{Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle};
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
    /// Built once per load, so export has nothing to compute.
    pub(crate) csv: String,
}

/// A shadcn card used as a Cloudscape "container": a title, optional count and actions,
/// then the content.
#[component]
pub(crate) fn Container(
    #[props(into)] title: String,
    #[props(into, optional)] description: Option<String>,
    #[props(optional)] actions: Option<Element>,
    children: Element,
) -> Element {
    rsx! {
        Card {
            CardHeader { class: "flex flex-row items-start justify-between gap-3",
                div { class: "flex min-w-0 flex-col gap-1",
                    CardTitle { class: "text-base", "{title}" }
                    if let Some(text) = description {
                        CardDescription { "{text}" }
                    }
                }
                if let Some(actions) = actions {
                    CardAction { class: "flex flex-wrap items-center gap-2", {actions} }
                }
            }
            CardContent { class: "flex flex-col gap-4", {children} }
        }
    }
}

/// Joins `parts` into one CSV, saves it to Downloads, and reports the result in the
/// message bar. `name` goes in the file name (a profile, or `all-profiles`).
pub(crate) fn save_export(state: &crate::AppState, view: &str, name: &str, parts: &[&str]) {
    let result = hawkins_core::export::combine_csv(parts.iter().copied())
        .map_err(|e| e.to_string())
        .and_then(|body| {
            let today = Date::today_utc().map_err(|e| e.to_string())?;
            export::save_csv(view, name, today, &body).map_err(|e| e.to_string())
        });
    match result {
        Ok(path) => {
            let file = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            state.flash(FlashKind::Success, format!("Saved {file} to Downloads."), Some(path));
        }
        Err(e) => state.flash(FlashKind::Error, format!("Export failed: {e}"), None),
    }
}

/// The "Export CSV" button for a page's data: every loaded profile in one file.
#[component]
pub(crate) fn ExportCsv(
    view: &'static str,
    profiles: Vec<ProfileName>,
    parts: Vec<String>,
    #[props(into, default = "Export CSV".to_owned())] text: String,
) -> Element {
    let state = use_context::<crate::AppState>();
    let name = match profiles.as_slice() {
        [one] => one.to_string(),
        _ => "all-profiles".to_owned(),
    };
    let ready = parts.len();
    let title = format!("One CSV with {ready} of {} profiles", profiles.len());
    rsx! {
        Button {
            variant: ButtonVariant::Outline,
            size: ButtonSize::Sm,
            disabled: parts.is_empty(),
            title,
            onclick: move |_| {
                let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
                save_export(&state, view, &name, &refs);
            },
            "{text}"
        }
    }
}

/// [`ProfilePick`] value meaning "every profile".
pub(crate) const ALL_PROFILES: &str = "*";

/// True if `profile` passes a [`ProfilePick`] value.
pub(crate) fn profile_matches(pick: &str, profile: &ProfileName) -> bool {
    pick == ALL_PROFILES || profile.as_str() == pick
}

/// Narrows a table to one profile, or shows all of them.
#[component]
pub(crate) fn ProfilePick(profiles: Vec<ProfileName>, value: Signal<String>) -> Element {
    let mut value = value;
    let mut options = vec![(ALL_PROFILES.to_owned(), "All profiles".to_owned())];
    options.extend(profiles.iter().map(|p| (p.to_string(), p.to_string())));
    rsx! {
        Choice { value: value(), options, class: "w-48", on_pick: move |key: String| value.set(key) }
    }
}

/// Adds amounts. A sum too large for [`Usd`] stops growing instead of failing.
pub(crate) fn sum_usd(amounts: impl IntoIterator<Item = Usd>) -> Usd {
    amounts.into_iter().fold(Usd::ZERO, |sum, a| sum.checked_add(a).unwrap_or(sum))
}

/// Text that acts as a link to another page or an action.
#[component]
pub(crate) fn TextLink(onclick: EventHandler<MouseEvent>, #[props(into, optional)] title: Option<String>, children: Element) -> Element {
    rsx! {
        button {
            r#type: "button",
            class: "max-w-full truncate text-left font-medium underline-offset-4 hover:underline",
            title,
            onclick: move |e| onclick.call(e),
            {children}
        }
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
