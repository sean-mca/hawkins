//! Overview, the start page: this month against last month, six months of cost, the top
//! services, and budgets, for every picked profile at once.
//!
//! Click a month in the chart or a service in the table to open Explore with that filter.

use dioxus::prelude::*;
use futures_util::future::join;
use hawkins_aws::{Dashboard, Session, fetch_dashboard, fetch_trend};
use hawkins_core::export::{cost_csv, trend_csv};
use hawkins_core::{BudgetStatus, CostTrend, Date, Month, ProfileName, ServiceCost, Usd};

use crate::AppState;
use crate::Feeds;
use crate::chart::{ColumnChart, Period, Series, slot_color};
use crate::explore::ExploreState;
use crate::feed::{BatchRef, ProfileErrors, Refresh, SkeletonRows, snapshot};
use crate::nav::PageHeader;
use crate::shared::{
    ALL_PROFILES, Bar, Container, ExportCsv, Loaded, Problem, ProfilePick, Stat, Stats, TextLink, change_class,
    change_text, percent, profile_matches, sum_usd,
};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::ui::empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle};
use crate::ui::table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow, TableWrapper};

/// Months in the trend chart, including this one.
const TREND_MONTHS: u32 = 6;
/// Service rows shown before "Show all".
const TOP_SERVICES: usize = 15;

/// One profile's overview.
pub(crate) struct Overview {
    dashboard: Dashboard,
    trend: CostTrend,
    /// The trend as CSV. The cost CSV (services and budgets) is in [`Loaded::csv`].
    trend_csv: String,
}

/// Loads the dashboard and the trend for one profile at the same time.
pub(crate) async fn load_overview(profile: ProfileName) -> Result<Loaded<Overview>, Problem> {
    let session = Session::connect(profile).await?;
    let today = Date::today_utc()?;
    let (dashboard, trend) = join(fetch_dashboard(&session, today), fetch_trend(&session, today, TREND_MONTHS)).await;
    let (dashboard, trend) = (dashboard?, trend?);
    // Budgets that could not be read are left out of the CSV; the page shows why.
    let csv = cost_csv(session.profile(), &dashboard.summary, dashboard.budgets.as_deref().unwrap_or_default());
    let trend_csv = trend_csv(session.profile(), session.account(), &trend);
    Ok(Loaded { account: session.account().clone(), value: Overview { dashboard, trend, trend_csv }, csv })
}

#[component]
pub(crate) fn OverviewPage() -> Element {
    let state = use_context::<AppState>();
    let feeds = use_context::<Feeds>();
    let (batch, busy) = snapshot(&feeds.overview);
    let picked = state.picked();
    let count = picked.len();
    let description =
        if count == 1 { "This month against last month.".to_owned() } else { format!("This month against last month, {count} profiles together.") };

    rsx! {
        PageHeader {
            title: "Overview",
            description,
            actions: rsx! { Refresh { at: batch.as_ref().map(|b| b.at.clone()), busy } },
        }
        match batch {
            None => rsx! {
                div { class: "flex flex-col gap-4",
                    Container { title: "Cost per month", SkeletonRows { rows: 4 } }
                    Container { title: "Top services", SkeletonRows {} }
                }
            },
            Some(batch) => rsx! { Body { batch: BatchRef(batch), profiles: picked } },
        }
    }
}

type Shared = BatchRef<Overview>;

#[component]
fn Body(batch: Shared, profiles: Vec<ProfileName>) -> Element {
    let shared = batch.clone();
    let batch = batch.0;
    let failed = batch.failed();
    let loaded: Vec<(&ProfileName, &Loaded<Overview>)> = batch.loaded().collect();
    if loaded.is_empty() {
        return rsx! { ProfileErrors { failed } };
    }
    let current = sum_usd(loaded.iter().map(|(_, l)| l.value.dashboard.summary.current_total()));
    let last = sum_usd(loaded.iter().map(|(_, l)| l.value.dashboard.summary.last_total()));
    let month = loaded.first().map(|(_, l)| l.value.dashboard.summary.month().label()).unwrap_or_default();
    let accounts = loaded.iter().map(|(p, l)| format!("{p}: {}", l.account)).collect::<Vec<_>>().join(", ");
    let trend_parts: Vec<String> = loaded.iter().map(|(_, l)| l.value.trend_csv.clone()).collect();
    let cost_parts: Vec<String> = batch.csv_parts().into_iter().map(str::to_owned).collect();

    rsx! {
        ProfileErrors { failed }
        div { class: "flex flex-col gap-4",
            Stats {
                Stat { label: format!("{month} so far"), value: current.to_string(), note: None }
                Stat { label: "Last month".to_owned(), value: last.to_string(), note: None }
                Stat { label: "Change".to_owned(), value: change_text(last, current), note: Some("partial month vs full month".to_owned()) }
                Stat { label: "Accounts".to_owned(), value: loaded.len().to_string(), note: Some(accounts) }
            }
            Container {
                title: "Cost per month",
                description: "Click a month to explore it by day.",
                actions: rsx! { ExportCsv { view: "trend", profiles: profiles.clone(), parts: trend_parts } },
                TrendChart { batch: shared.clone() }
            }
            Container {
                title: "Top services",
                description: "Click a service to explore its last 30 days by usage type.",
                actions: rsx! { ExportCsv { view: "cost", profiles: profiles.clone(), parts: cost_parts, text: "Export CSV (with budgets)" } },
                Services { batch: shared.clone(), profiles: profiles.clone() }
            }
            Container { title: "Budgets", description: "USD budgets in each account.",
                Budgets { batch: shared, profiles }
            }
        }
    }
}

/// Six months of cost, one stacked part per profile.
#[component]
fn TrendChart(batch: Shared) -> Element {
    let state = use_context::<AppState>();
    let form = use_context::<ExploreState>();
    let loaded: Vec<(&ProfileName, &Loaded<Overview>)> = batch.0.loaded().collect();
    let months: Vec<Month> =
        loaded.first().map(|(_, l)| l.value.trend.points().iter().map(|p| p.month()).collect()).unwrap_or_default();
    let several = loaded.len() > 1;
    let series: Vec<Series> = loaded
        .iter()
        .enumerate()
        .map(|(i, (profile, l))| Series {
            name: if several { profile.to_string() } else { "Cost".to_owned() },
            color: slot_color((i < 5).then_some(i)),
            values: months
                .iter()
                .map(|m| l.value.trend.points().iter().find(|p| p.month() == *m).map_or(Usd::ZERO, |p| p.amount()))
                .collect(),
        })
        .collect();
    let picks = months.clone();
    rsx! {
        ColumnChart {
            label: "Total cost per month",
            periods: months.iter().map(|m| Period { tick: m.label(), title: m.label() }).collect::<Vec<_>>(),
            series,
            partial_last: true,
            on_select: move |i: usize| {
                if let Some(month) = picks.get(i) {
                    form.drill_month(*month);
                    state.go(crate::nav::Page::Explore);
                }
            },
        }
        p { class: "text-xs text-muted-foreground", "The lighter column is this month so far." }
    }
}

#[component]
fn Services(batch: Shared, profiles: Vec<ProfileName>) -> Element {
    let state = use_context::<AppState>();
    let form = use_context::<ExploreState>();
    let pick = use_signal(|| ALL_PROFILES.to_owned());
    let mut show_all = use_signal(|| false);
    let several = profiles.len() > 1;
    let picked = pick();
    let mut rows: Vec<(&ProfileName, &ServiceCost, Usd)> = batch
        .0
        .loaded()
        .filter(|(p, _)| profile_matches(&picked, p))
        .flat_map(|(p, l)| {
            let total = l.value.dashboard.summary.current_total();
            l.value.dashboard.summary.services().iter().map(move |s| (p, s, total))
        })
        .collect();
    rows.sort_by(|a, b| b.1.current().cmp(&a.1.current()).then_with(|| a.1.service().cmp(b.1.service())));
    let count = rows.len();
    let shown = if show_all() { count } else { count.min(TOP_SERVICES) };

    rsx! {
        if several {
            div { class: "flex items-center gap-2",
                ProfilePick { profiles: profiles.clone(), value: pick }
            }
        }
        if rows.is_empty() {
            Empty {
                EmptyHeader {
                    EmptyTitle { "No costs this month or last month" }
                    EmptyDescription { "Costs show here a day or so after AWS records them." }
                }
            }
        } else {
            TableWrapper { class: "max-h-none",
                Table {
                    TableHeader {
                        TableRow {
                            TableHead { "Service" }
                            if several { TableHead { "Profile" } }
                            TableHead { class: "text-right", "This month" }
                            TableHead { class: "text-right", "Last month" }
                            TableHead { class: "text-right", "Change" }
                            TableHead { class: "w-[18%]", "Share of profile" }
                        }
                    }
                    TableBody {
                        for (profile, service, total) in rows.into_iter().take(shown) {
                            {
                                let name = service.service().to_owned();
                                rsx! {
                                    TableRow { key: "{profile}/{name}",
                                        TableCell { class: "max-w-[340px] py-2",
                                            TextLink {
                                                title: "Explore {name}",
                                                onclick: move |_| {
                                                    form.drill_service(&name);
                                                    state.go(crate::nav::Page::Explore);
                                                },
                                                "{service.service()}"
                                            }
                                        }
                                        if several { TableCell { class: "py-2 text-muted-foreground", "{profile}" } }
                                        TableCell { class: "py-2 text-right tabular-nums", "{service.current()}" }
                                        TableCell { class: "py-2 text-right tabular-nums text-muted-foreground", "{service.last()}" }
                                        TableCell { class: "py-2 text-right tabular-nums {change_class(service.last(), service.current())}",
                                            "{change_text(service.last(), service.current())}"
                                        }
                                        TableCell { class: "py-2", Bar { width: percent(service.current(), total) } }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if count > TOP_SERVICES {
                div { class: "flex items-center gap-2 text-xs text-muted-foreground",
                    "Showing {shown} of {count}."
                    Button {
                        variant: ButtonVariant::Link,
                        size: ButtonSize::Sm,
                        onclick: move |_| show_all.toggle(),
                        if show_all() { "Show top {TOP_SERVICES}" } else { "Show all" }
                    }
                }
            }
        }
    }
}

#[component]
fn Budgets(batch: Shared, profiles: Vec<ProfileName>) -> Element {
    let several = profiles.len() > 1;
    let mut rows: Vec<(&ProfileName, &BudgetStatus)> = Vec::new();
    let mut problems: Vec<(&ProfileName, Problem)> = Vec::new();
    for (profile, l) in batch.0.loaded() {
        match &l.value.dashboard.budgets {
            Ok(list) => rows.extend(list.iter().map(|b| (profile, b))),
            Err(e) => problems.push((profile, Problem::from_ref(e))),
        }
    }
    rsx! {
        for (profile, problem) in problems {
            p { key: "{profile}", class: "selectable text-xs text-warning",
                "Budgets for {profile} could not be read: {problem.message}"
            }
        }
        if rows.is_empty() {
            p { class: "text-sm text-muted-foreground", "No USD budgets. Budgets are set up in the AWS Billing console." }
        } else {
            TableWrapper { class: "max-h-none",
                Table {
                    TableHeader {
                        TableRow {
                            TableHead { "Budget" }
                            if several { TableHead { "Profile" } }
                            TableHead { class: "text-right", "Spent" }
                            TableHead { class: "text-right", "Limit" }
                            TableHead { class: "text-right", "Forecast" }
                            TableHead { class: "w-[22%]", "Used" }
                        }
                    }
                    TableBody {
                        for (profile, budget) in rows {
                            TableRow { key: "{profile}/{budget.name()}",
                                TableCell { class: "py-2", "{budget.name()}" }
                                if several { TableCell { class: "py-2 text-muted-foreground", "{profile}" } }
                                TableCell { class: "py-2 text-right tabular-nums", "{budget.actual()}" }
                                TableCell { class: "py-2 text-right tabular-nums text-muted-foreground", "{budget.limit()}" }
                                TableCell { class: "py-2 text-right tabular-nums text-muted-foreground",
                                    if let Some(f) = budget.forecast() { "{f}" } else { "—" }
                                }
                                TableCell { class: "py-2",
                                    div { class: "flex items-center gap-2",
                                        Bar { width: percent(budget.actual(), budget.limit()), over: budget.is_over() }
                                        span { class: "w-10 text-right text-xs tabular-nums text-muted-foreground",
                                            if let Some(p) = budget.used_permille() { "{p / 10}%" }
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
