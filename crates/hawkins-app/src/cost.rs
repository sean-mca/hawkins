//! Cost view (this month vs last, by service, budgets) and Trend view (monthly totals).

use dioxus::prelude::*;
use hawkins_aws::{Dashboard, Session, fetch_dashboard, fetch_trend};
use hawkins_core::export::{cost_csv, trend_csv};
use hawkins_core::{CostSummary, CostTrend, Date, ProfileName};

use crate::chart::{ColumnChart, Period, Series, slot_color};
use crate::shared::{use_publish_csv, Bar, Loaded, Problem, ProblemView, Stat, Stats, card, change_class, change_text, percent};
use crate::ui::table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow, TableWrapper};
use crate::{AppState, Tab};

/// Months in the trend view, including the current one.
const TREND_MONTHS: u32 = 6;
/// Services shown in the dashboard table.
const TOP_SERVICES: usize = 12;

async fn load_dashboard(profile: ProfileName) -> Result<Loaded<Dashboard>, Problem> {
    let session = Session::connect(profile).await?;
    let value = fetch_dashboard(&session, Date::today_utc()?).await?;
    // Budgets that could not be read are left out; the card shows why.
    let budgets = value.budgets.as_deref().unwrap_or_default();
    let csv = cost_csv(session.profile(), &value.summary, budgets);
    Ok(Loaded { account: session.account().clone(), value, csv })
}

async fn load_trend(profile: ProfileName) -> Result<Loaded<CostTrend>, Problem> {
    let session = Session::connect(profile).await?;
    let value = fetch_trend(&session, Date::today_utc()?, TREND_MONTHS).await?;
    let csv = trend_csv(session.profile(), session.account(), &value);
    Ok(Loaded { account: session.account().clone(), value, csv })
}

#[component]
pub(crate) fn DashboardCard(profile: ProfileName) -> Element {
    let state = use_context::<AppState>();
    let name = profile.clone();
    let data = use_resource(move || {
        let profile = profile.clone();
        let _generation = (state.generation)();
        load_dashboard(profile)
    });
    use_publish_csv(Tab::Dashboard.slug(), name.clone(), data);
    let guard = data.read();
    card(&name, Tab::Dashboard.slug(), (*guard).as_ref(), dashboard_body)
}

#[component]
pub(crate) fn TrendCard(profile: ProfileName) -> Element {
    let state = use_context::<AppState>();
    let name = profile.clone();
    let data = use_resource(move || {
        let profile = profile.clone();
        let _generation = (state.generation)();
        load_trend(profile)
    });
    use_publish_csv(Tab::Trend.slug(), name.clone(), data);
    let guard = data.read();
    card(&name, Tab::Trend.slug(), (*guard).as_ref(), trend_body)
}

fn dashboard_body(dashboard: &Dashboard) -> Element {
    let summary: &CostSummary = &dashboard.summary;
    let (current, last) = (summary.current_total(), summary.last_total());
    let month = summary.month().label();
    rsx! {
        Stats {
            Stat { label: format!("{month} so far"), value: current.to_string(), note: None }
            Stat { label: "Last month".to_owned(), value: last.to_string(), note: None }
            Stat {
                label: "Change".to_owned(),
                value: change_text(last, current),
                note: Some("partial month vs full month".to_owned()),
            }
        }
        TableWrapper {
            Table {
                TableHeader {
                    TableRow {
                        TableHead { "Service" }
                        TableHead { class: "text-right", "This month" }
                        TableHead { class: "text-right", "Last month" }
                        TableHead { class: "text-right", "Change" }
                        TableHead { class: "w-[22%]", "Share" }
                    }
                }
                TableBody {
                    for service in summary.services().iter().take(TOP_SERVICES) {
                        TableRow {
                            TableCell { class: "max-w-[340px] truncate", "{service.service()}" }
                            TableCell { class: "text-right tabular-nums", "{service.current()}" }
                            TableCell { class: "text-right tabular-nums text-muted-foreground", "{service.last()}" }
                            TableCell { class: "text-right tabular-nums {change_class(service.last(), service.current())}",
                                "{change_text(service.last(), service.current())}"
                            }
                            TableCell { Bar { width: percent(service.current(), current) } }
                        }
                    }
                }
            }
        }
        if summary.services().len() > TOP_SERVICES {
            p { class: "text-xs text-muted-foreground", "Showing top {TOP_SERVICES} of {summary.services().len()} services." }
        }
        h3 { class: "text-sm font-semibold", "Budgets" }
        match &dashboard.budgets {
            Err(e) => rsx! { ProblemView { problem: Problem::from_ref(e) } },
            Ok(budgets) if budgets.is_empty() => rsx! { p { class: "text-xs text-muted-foreground", "No USD budgets in this account." } },
            Ok(budgets) => rsx! {
                div { class: "flex flex-col gap-3",
                    for budget in budgets {
                        div { class: "flex flex-col gap-1.5",
                            div { class: "flex justify-between",
                                span { "{budget.name()}" }
                                span { class: "font-mono text-xs",
                                    "{budget.actual()} / {budget.limit()}"
                                    if let Some(p) = budget.used_permille() { " ({p / 10}%)" }
                                }
                            }
                            Bar { width: percent(budget.actual(), budget.limit()), over: budget.is_over() }
                            if let Some(forecast) = budget.forecast() {
                                p { class: "text-xs text-muted-foreground", "Forecast: {forecast}" }
                            }
                        }
                    }
                }
            },
        }
    }
}

fn trend_body(trend: &CostTrend) -> Element {
    let points = trend.points();
    rsx! {
        ColumnChart {
            label: "Total cost per month",
            periods: points.iter().map(|p| Period { tick: p.month().label(), title: p.month().label() }).collect::<Vec<_>>(),
            series: vec![Series { name: "Cost".to_owned(), color: slot_color(Some(0)), values: points.iter().map(|p| p.amount()).collect() }],
            partial_last: true,
        }
        TableWrapper {
            Table {
                TableHeader {
                    TableRow {
                        TableHead { "Month" }
                        TableHead { class: "text-right", "Cost" }
                        TableHead { class: "text-right", "Change" }
                    }
                }
                TableBody {
                    for (i, point) in points.iter().enumerate() {
                        TableRow {
                            TableCell { "{point.month().label()}" }
                            TableCell { class: "text-right tabular-nums", "{point.amount()}" }
                            match i.checked_sub(1).and_then(|prev| points.get(prev)) {
                                Some(prev) => rsx! {
                                    TableCell { class: "text-right tabular-nums {change_class(prev.amount(), point.amount())}",
                                        "{change_text(prev.amount(), point.amount())}"
                                    }
                                },
                                None => rsx! { TableCell { class: "text-right text-muted-foreground", "—" } },
                            }
                        }
                    }
                }
            }
        }
        p { class: "text-xs text-muted-foreground", "The last month is partial (month to date). The lighter bar is month to date." }
    }
}
