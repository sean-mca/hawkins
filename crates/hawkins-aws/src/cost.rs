//! Cost Explorer and Budgets calls.

use std::collections::{BTreeMap, HashMap};

use aws_sdk_costexplorer::types::{
    DateInterval, Granularity, GroupDefinition, GroupDefinitionType, MetricValue, ResultByTime,
};
use hawkins_core::{BudgetStatus, CostSummary, CostTrend, Date, Month, ProfileName, Usd};

use crate::error::{FetchError, classify};
use crate::session::Session;

const METRIC: &str = "UnblendedCost";
const OP_COST: &str = "ce:GetCostAndUsage";
const OP_BUDGETS: &str = "budgets:DescribeBudgets";

/// Cost summary plus budgets. Budgets fail on their own: many roles can read costs but not budgets.
#[derive(Debug)]
pub struct Dashboard {
    /// This month and last month, by service.
    pub summary: CostSummary,
    /// Budgets, or why they could not be read.
    pub budgets: Result<Vec<BudgetStatus>, FetchError>,
}

/// Fetches this month's and last month's cost by service, and all budgets.
///
/// `today` is the current UTC date. This month counts up to and including `today`.
///
/// # Errors
///
/// Returns a [`FetchError`] if the cost call fails. A budgets failure is kept in
/// [`Dashboard::budgets`] instead.
pub async fn fetch_dashboard(session: &Session, today: Date) -> Result<Dashboard, FetchError> {
    let profile = session.profile();
    let calendar = |e: hawkins_core::CalendarError| FetchError::bad_data(profile, OP_COST, e.to_string());
    let this_month = Month::of(today);
    let last_month = this_month.prev().map_err(calendar)?;
    let end = today.next_day().map_err(calendar)?;

    let client = aws_sdk_costexplorer::Client::new(&session.billing_config());
    let group = GroupDefinition::builder()
        .r#type(GroupDefinitionType::Dimension)
        .key("SERVICE")
        .build();
    let results = cost_and_usage(&client, profile, last_month.first_day(), end, Some(group)).await?;

    let mut current = BTreeMap::new();
    let mut last = BTreeMap::new();
    for result in &results {
        let month = result_month(profile, result)?;
        let target = if month == this_month {
            &mut current
        } else if month == last_month {
            &mut last
        } else {
            continue;
        };
        for group in result.groups() {
            let Some(service) = group.keys().first() else { continue };
            let amount = metric_amount(profile, group.metrics())?;
            add_to(target, service.clone(), amount).map_err(|r| FetchError::bad_data(profile, OP_COST, r))?;
        }
    }

    let summary = CostSummary::new(session.account().clone(), this_month, &current, &last)
        .map_err(|e| FetchError::bad_data(profile, OP_COST, e.to_string()))?;
    let budgets = fetch_budgets(session).await;
    Ok(Dashboard { summary, budgets })
}

/// Fetches total cost per month for the last `months` months, including the current one.
///
/// Months with no cost data appear as zero.
///
/// # Errors
///
/// Returns a [`FetchError`] if the cost call fails or returns unreadable data.
pub async fn fetch_trend(session: &Session, today: Date, months: u32) -> Result<CostTrend, FetchError> {
    let profile = session.profile();
    let calendar = |e: hawkins_core::CalendarError| FetchError::bad_data(profile, OP_COST, e.to_string());
    let this_month = Month::of(today);
    let first = this_month.back(months.saturating_sub(1)).map_err(calendar)?;
    let end = today.next_day().map_err(calendar)?;

    let mut totals = BTreeMap::new();
    let mut month = first;
    while month <= this_month {
        totals.insert(month, Usd::ZERO);
        month = month.next().map_err(calendar)?;
    }

    let client = aws_sdk_costexplorer::Client::new(&session.billing_config());
    for result in cost_and_usage(&client, profile, first.first_day(), end, None).await? {
        let month = result_month(profile, &result)?;
        let amount = metric_amount(profile, result.total())?;
        if let Some(slot) = totals.get_mut(&month) {
            *slot = slot
                .checked_add(amount)
                .map_err(|e| FetchError::bad_data(profile, OP_COST, e.to_string()))?;
        }
    }
    Ok(CostTrend::new(&totals))
}

/// Runs `GetCostAndUsage` monthly over `[start, end)` and follows every page.
async fn cost_and_usage(
    client: &aws_sdk_costexplorer::Client,
    profile: &ProfileName,
    start: Date,
    end: Date,
    group: Option<GroupDefinition>,
) -> Result<Vec<ResultByTime>, FetchError> {
    let period = DateInterval::builder()
        .start(start.to_string())
        .end(end.to_string())
        .build()
        .map_err(|e| FetchError::bad_data(profile, OP_COST, e.to_string()))?;
    let mut out = Vec::new();
    let mut token: Option<String> = None;
    loop {
        let page = client
            .get_cost_and_usage()
            .time_period(period.clone())
            .granularity(Granularity::Monthly)
            .metrics(METRIC)
            .set_group_by(group.clone().map(|g| vec![g]))
            .set_next_page_token(token.take())
            .send()
            .await
            .map_err(|e| classify(profile, OP_COST, &e))?;
        out.extend(page.results_by_time().iter().cloned());
        match page.next_page_token() {
            Some(next) if !next.is_empty() => token = Some(next.to_owned()),
            _ => return Ok(out),
        }
    }
}

fn result_month(profile: &ProfileName, result: &ResultByTime) -> Result<Month, FetchError> {
    let start = result
        .time_period()
        .ok_or_else(|| FetchError::bad_data(profile, OP_COST, "result without time period"))?
        .start();
    Date::parse_iso(start)
        .map(Month::of)
        .map_err(|e| FetchError::bad_data(profile, OP_COST, e.to_string()))
}

/// Reads the cost metric. A missing metric means no spend.
fn metric_amount(profile: &ProfileName, metrics: Option<&HashMap<String, MetricValue>>) -> Result<Usd, FetchError> {
    match metrics.and_then(|m| m.get(METRIC)).and_then(MetricValue::amount) {
        None => Ok(Usd::ZERO),
        Some(text) => Usd::parse(text).map_err(|e| FetchError::bad_data(profile, OP_COST, e.to_string())),
    }
}

fn add_to(map: &mut BTreeMap<String, Usd>, key: String, amount: Usd) -> Result<(), String> {
    let slot = map.entry(key).or_insert(Usd::ZERO);
    *slot = slot.checked_add(amount).map_err(|e| e.to_string())?;
    Ok(())
}

/// Reads all cost budgets in the account. Budgets not in USD are skipped.
async fn fetch_budgets(session: &Session) -> Result<Vec<BudgetStatus>, FetchError> {
    let profile = session.profile();
    let bad = |reason: String| FetchError::bad_data(profile, OP_BUDGETS, reason);
    let client = aws_sdk_budgets::Client::new(&session.billing_config());
    let mut pages = client
        .describe_budgets()
        .account_id(session.account().as_str())
        .into_paginator()
        .send();

    let mut out = Vec::new();
    while let Some(page) = pages.next().await {
        let page = page.map_err(|e| classify(profile, OP_BUDGETS, &e))?;
        for budget in page.budgets() {
            let Some(limit) = budget.budget_limit() else { continue };
            if limit.unit() != "USD" {
                continue;
            }
            let spend = budget.calculated_spend();
            let parse = |s: Option<&aws_sdk_budgets::types::Spend>| {
                s.map(|s| Usd::parse(s.amount())).transpose().map_err(|e| bad(e.to_string()))
            };
            let limit = Usd::parse(limit.amount()).map_err(|e| bad(e.to_string()))?;
            let actual = parse(spend.and_then(|s| s.actual_spend()))?.unwrap_or(Usd::ZERO);
            let forecast = parse(spend.and_then(|s| s.forecasted_spend()))?;
            out.push(BudgetStatus::new(budget.budget_name(), limit, actual, forecast).map_err(|e| bad(e.to_string()))?);
        }
    }
    out.sort_by(|a, b| a.name().cmp(b.name()));
    Ok(out)
}
