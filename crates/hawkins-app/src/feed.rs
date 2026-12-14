//! Loading the same data for every picked profile at once.
//!
//! A [`Feed`] is a Dioxus resource whose value is one [`Batch`]: a result per profile plus
//! when it finished. The resource keeps its last value while it reloads, so pages keep
//! showing old data (with "Updating…") instead of going blank on Refresh.

use std::future::Future;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use dioxus::prelude::*;
use futures_util::future::join_all;
use hawkins_core::ProfileName;

use crate::shared::{Loaded, Problem};
use crate::ui::alert::{Alert, AlertDescription, AlertTitle, AlertVariant};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::ui::skeleton::Skeleton;
use crate::ui::spinner::Spinner;

const SECS_PER_DAY: u64 = 86_400;

/// One profile's load.
pub(crate) struct ProfileResult<T> {
    pub(crate) profile: ProfileName,
    pub(crate) result: Result<Loaded<T>, Problem>,
}

/// Every picked profile's load, and when it finished.
pub(crate) struct Batch<T> {
    pub(crate) results: Vec<ProfileResult<T>>,
    /// Finish time as `HH:MM UTC`.
    pub(crate) at: String,
}

impl<T> Batch<T> {
    /// Profiles that loaded, in profile order.
    pub(crate) fn loaded(&self) -> impl Iterator<Item = (&ProfileName, &Loaded<T>)> {
        self.results.iter().filter_map(|r| r.result.as_ref().ok().map(|l| (&r.profile, l)))
    }

    /// Profiles that failed, with why.
    pub(crate) fn failed(&self) -> Vec<(ProfileName, Problem)> {
        self.results.iter().filter_map(|r| r.result.as_ref().err().map(|p| (r.profile.clone(), p.clone()))).collect()
    }

    /// The CSV of every loaded profile, for joining into one file.
    pub(crate) fn csv_parts(&self) -> Vec<&str> {
        self.loaded().map(|(_, l)| l.csv.as_str()).collect()
    }
}

/// A batch as a component prop. Compared by pointer: a new load is a new value.
pub(crate) struct BatchRef<T>(pub(crate) Rc<Batch<T>>);

impl<T> Clone for BatchRef<T> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<T> PartialEq for BatchRef<T> {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// A resource holding the latest [`Batch`]. `None` inside means "not asked for yet".
pub(crate) type Feed<T> = Resource<Option<Rc<Batch<T>>>>;

/// A feed that loads only while `active` is true and only when `inputs` changed since the
/// last load. While inactive, or with the same inputs, it keeps the last batch, so moving
/// between pages never repeats AWS calls. `load` returning `None` means nothing to load.
pub(crate) fn use_feed<K, T, Fut>(
    active: impl Fn() -> bool + 'static,
    inputs: impl Fn() -> K + 'static,
    load: impl Fn(K) -> Fut + 'static,
) -> Feed<T>
where
    K: PartialEq + Clone + 'static,
    T: 'static,
    Fut: Future<Output = Option<Rc<Batch<T>>>> + 'static,
{
    let mut last: Signal<Option<(K, Rc<Batch<T>>)>> = use_signal(|| None);
    use_resource(move || {
        let key = inputs();
        let is_active = active();
        let cached = last
            .peek()
            .as_ref()
            .filter(|(k, _)| !is_active || *k == key)
            .map(|(_, batch)| Rc::clone(batch));
        let job = (cached.is_none() && is_active).then(|| load(key.clone()));
        async move {
            if cached.is_some() {
                return cached;
            }
            let batch = job?.await;
            if let Some(batch) = &batch {
                last.set(Some((key, Rc::clone(batch))));
            }
            batch
        }
    })
}

/// Runs `load` for every profile at the same time.
pub(crate) async fn run_all<T, F, Fut>(profiles: Vec<ProfileName>, load: F) -> Option<Rc<Batch<T>>>
where
    F: Fn(ProfileName) -> Fut,
    Fut: Future<Output = Result<Loaded<T>, Problem>>,
{
    let jobs = profiles.into_iter().map(|profile| {
        let job = load(profile.clone());
        async move { ProfileResult { profile, result: job.await } }
    });
    let results = join_all(jobs).await;
    Some(Rc::new(Batch { results, at: clock_utc() }))
}

/// The current UTC time as `HH:MM UTC`.
pub(crate) fn clock_utc() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) % SECS_PER_DAY;
    format!("{:02}:{:02} UTC", secs / 3600, secs % 3600 / 60)
}

/// The latest batch, if any, and whether a newer one is loading.
pub(crate) fn snapshot<T>(feed: &Feed<T>) -> (Option<Rc<Batch<T>>>, bool) {
    let busy = feed.pending();
    (feed.read().clone().flatten(), busy)
}

/// "Last updated 14:02 UTC", or "Updating…" with a spinner.
#[component]
pub(crate) fn Freshness(at: Option<String>, busy: bool) -> Element {
    rsx! {
        span { class: "flex items-center gap-1.5 text-xs text-muted-foreground",
            if busy {
                Spinner { class: "size-3.5" }
                "Updating…"
            } else if let Some(at) = at {
                "Last updated {at}"
            }
        }
    }
}

/// "Last updated" and the Refresh button, for a page header.
#[component]
pub(crate) fn Refresh(at: Option<String>, busy: bool) -> Element {
    let state = use_context::<crate::AppState>();
    let mut generation = state.generation;
    rsx! {
        Freshness { at, busy }
        Button {
            variant: ButtonVariant::Outline,
            size: ButtonSize::Sm,
            disabled: busy,
            onclick: move |_| *generation.write() += 1,
            "Refresh"
        }
    }
}

/// A warning above a page's data, listing the profiles that failed.
#[component]
pub(crate) fn ProfileErrors(failed: Vec<(ProfileName, Problem)>) -> Element {
    if failed.is_empty() {
        return rsx! {};
    }
    let count = failed.len();
    rsx! {
        Alert { variant: AlertVariant::Destructive, class: "mb-4",
            AlertTitle {
                if count == 1 { "1 profile could not be loaded" } else { "{count} profiles could not be loaded" }
            }
            AlertDescription { class: "flex flex-col gap-2",
                for (profile, problem) in failed {
                    div { key: "{profile}", class: "flex flex-col gap-1",
                        p { class: "selectable break-words",
                            span { class: "font-medium text-foreground", "{profile}: " }
                            "{problem.message}"
                        }
                        if let Some(hint) = problem.hint {
                            code { class: "w-fit rounded-md bg-muted px-2 py-1 font-mono text-xs text-foreground", "{hint}" }
                        }
                    }
                }
                p { class: "text-muted-foreground", "Other profiles are shown. Press Refresh to try again." }
            }
        }
    }
}

/// Grey placeholder rows while a table loads for the first time.
#[component]
pub(crate) fn SkeletonRows(#[props(default = 5)] rows: usize) -> Element {
    rsx! {
        div { class: "flex flex-col gap-2.5 py-2",
            for i in 0..rows {
                div { key: "{i}", class: "flex gap-4",
                    Skeleton { class: "h-4 w-1/3" }
                    Skeleton { class: "h-4 w-1/6" }
                    Skeleton { class: "h-4 flex-1" }
                }
            }
        }
    }
}
