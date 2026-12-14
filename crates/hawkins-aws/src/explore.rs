//! Cost Explorer calls for user-built queries, plus the value lists that feed the filter pickers.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use aws_sdk_costexplorer::Client;
use aws_sdk_costexplorer::types::{
    DateInterval, Dimension as CeDimension, DimensionValues, Expression, Granularity, GroupDefinition,
    GroupDefinitionType, MatchOption, MetricValue, TagValues,
};
use hawkins_core::{
    CostMetric, Date, DateRange, Dimension, ExploreQuery, ExploreResult, Filter, FilterField, FilterMode, GroupBy,
    ProfileName, TagKey, Usd,
};

use crate::error::{FetchError, classify};
use crate::session::Session;

const OP_COST: &str = "ce:GetCostAndUsage";
const OP_DIMENSIONS: &str = "ce:GetDimensionValues";
const OP_TAGS: &str = "ce:GetTags";
/// Most values returned for one picker list. Cost Explorer pages are 1000 long.
const MAX_VALUES: usize = 5000;

/// Runs a user-built cost query.
///
/// Every page is read. Periods come from what Cost Explorer returns, so a monthly query that
/// starts mid-month has a first period starting on that day.
///
/// # Errors
///
/// Returns a [`FetchError`] if the call fails or returns unreadable data.
pub async fn fetch_explore(session: &Session, query: &ExploreQuery) -> Result<ExploreResult, FetchError> {
    let profile = session.profile();
    let bad = |reason: String| FetchError::bad_data(profile, OP_COST, reason);
    let period = interval(profile, query.range(), OP_COST)?;
    let metric = query.metric();
    let group = match query.group_by() {
        GroupBy::Total => None,
        GroupBy::Dimension(d) => {
            Some(GroupDefinition::builder().r#type(GroupDefinitionType::Dimension).key(d.api_name()).build())
        }
        GroupBy::Tag(key) => Some(GroupDefinition::builder().r#type(GroupDefinitionType::Tag).key(key.as_str()).build()),
    };
    let tag_prefix = match query.group_by() {
        GroupBy::Tag(key) => Some(format!("{key}$")),
        _ => None,
    };
    let granularity = Granularity::from(query.step().api_name());

    let client = Client::new(&session.billing_config());
    let mut periods = BTreeSet::new();
    let mut costs: BTreeMap<String, BTreeMap<Date, Usd>> = BTreeMap::new();
    let mut token: Option<String> = None;
    loop {
        let page = client
            .get_cost_and_usage()
            .time_period(period.clone())
            .granularity(granularity.clone())
            .metrics(metric.api_name())
            .set_filter(filter_expression(query.filters()))
            .set_group_by(group.clone().map(|g| vec![g]))
            .set_next_page_token(token.take())
            .send()
            .await
            .map_err(|e| classify(profile, OP_COST, &e))?;

        for result in page.results_by_time() {
            let start = result.time_period().ok_or_else(|| bad("result without time period".to_owned()))?.start();
            let start = Date::parse_iso(start).map_err(|e| bad(e.to_string()))?;
            periods.insert(start);
            if group.is_none() {
                let amount = amount(profile, metric, result.total())?;
                add(&mut costs, "Total", start, amount).map_err(bad)?;
                continue;
            }
            for g in result.groups() {
                let Some(raw) = g.keys().first() else { continue };
                let key = tag_prefix.as_deref().and_then(|p| raw.strip_prefix(p)).unwrap_or(raw);
                let amount = amount(profile, metric, g.metrics())?;
                add(&mut costs, key, start, amount).map_err(bad)?;
            }
        }
        match page.next_page_token() {
            Some(next) if !next.is_empty() => token = Some(next.to_owned()),
            _ => break,
        }
    }
    ExploreResult::new(&periods, &costs).map_err(|e| bad(e.to_string()))
}

/// Lists the values a dimension takes in `range`, sorted, for filter pickers.
///
/// # Errors
///
/// Returns a [`FetchError`] if the call fails.
pub async fn fetch_dimension_values(
    session: &Session,
    dimension: Dimension,
    range: DateRange,
) -> Result<Vec<String>, FetchError> {
    let profile = session.profile();
    let period = interval(profile, range, OP_DIMENSIONS)?;
    let client = Client::new(&session.billing_config());
    let mut out = BTreeSet::new();
    let mut token: Option<String> = None;
    loop {
        let page = client
            .get_dimension_values()
            .time_period(period.clone())
            .dimension(CeDimension::from(dimension.api_name()))
            .set_next_page_token(token.take())
            .send()
            .await
            .map_err(|e| classify(profile, OP_DIMENSIONS, &e))?;
        out.extend(page.dimension_values().iter().filter_map(|v| v.value()).map(str::to_owned));
        match page.next_page_token() {
            Some(next) if !next.is_empty() && out.len() < MAX_VALUES => token = Some(next.to_owned()),
            _ => return Ok(out.into_iter().take(MAX_VALUES).collect()),
        }
    }
}

/// Lists the cost allocation tag keys seen in `range`, sorted.
///
/// Only tags activated for cost allocation in the Billing console appear here.
///
/// # Errors
///
/// Returns a [`FetchError`] if the call fails.
pub async fn fetch_tag_keys(session: &Session, range: DateRange) -> Result<Vec<TagKey>, FetchError> {
    let keys = tags(session, range, None).await?;
    Ok(keys.iter().filter_map(|k| TagKey::new(k).ok()).collect())
}

/// Lists the values of one tag key seen in `range`, sorted. An empty value means "not tagged".
///
/// # Errors
///
/// Returns a [`FetchError`] if the call fails.
pub async fn fetch_tag_values(session: &Session, key: &TagKey, range: DateRange) -> Result<Vec<String>, FetchError> {
    tags(session, range, Some(key)).await
}

async fn tags(session: &Session, range: DateRange, key: Option<&TagKey>) -> Result<Vec<String>, FetchError> {
    let profile = session.profile();
    let period = interval(profile, range, OP_TAGS)?;
    let client = Client::new(&session.billing_config());
    let mut out = BTreeSet::new();
    let mut token: Option<String> = None;
    loop {
        let page = client
            .get_tags()
            .time_period(period.clone())
            .set_tag_key(key.map(|k| k.as_str().to_owned()))
            .set_next_page_token(token.take())
            .send()
            .await
            .map_err(|e| classify(profile, OP_TAGS, &e))?;
        out.extend(page.tags().iter().cloned());
        match page.next_page_token() {
            Some(next) if !next.is_empty() && out.len() < MAX_VALUES => token = Some(next.to_owned()),
            _ => return Ok(out.into_iter().take(MAX_VALUES).collect()),
        }
    }
}

fn interval(profile: &ProfileName, range: DateRange, op: &'static str) -> Result<DateInterval, FetchError> {
    let end = range.end_exclusive().map_err(|e| FetchError::bad_data(profile, op, e.to_string()))?;
    DateInterval::builder()
        .start(range.first().to_string())
        .end(end.to_string())
        .build()
        .map_err(|e| FetchError::bad_data(profile, op, e.to_string()))
}

/// All filters joined with AND. Cost Explorer rejects an AND with one member, so one filter
/// is sent as is.
fn filter_expression(filters: &[Filter]) -> Option<Expression> {
    let mut parts: Vec<Expression> = filters.iter().map(one_filter).collect();
    match parts.len() {
        0 => None,
        1 => parts.pop(),
        _ => Some(Expression::builder().set_and(Some(parts)).build()),
    }
}

fn one_filter(filter: &Filter) -> Expression {
    let values: Vec<String> = filter.values().iter().filter(|v| !v.is_empty()).cloned().collect();
    let matches = match filter.field() {
        FilterField::Dimension(d) => Expression::builder()
            .dimensions(
                DimensionValues::builder()
                    .key(CeDimension::from(d.api_name()))
                    .set_values(Some(values))
                    .build(),
            )
            .build(),
        FilterField::Tag(key) => tag_expression(key, values, filter.values().contains("")),
    };
    match filter.mode() {
        FilterMode::Include => matches,
        FilterMode::Exclude => Expression::builder().not(matches).build(),
    }
}

/// Tag values, plus "tag absent" when the empty value was picked.
fn tag_expression(key: &TagKey, values: Vec<String>, absent: bool) -> Expression {
    let has_values = !values.is_empty();
    let tagged = Expression::builder()
        .tags(TagValues::builder().key(key.as_str()).set_values(Some(values)).build())
        .build();
    if !absent {
        return tagged;
    }
    let missing = Expression::builder()
        .tags(TagValues::builder().key(key.as_str()).match_options(MatchOption::Absent).build())
        .build();
    if has_values { Expression::builder().or(tagged).or(missing).build() } else { missing }
}

/// Reads one metric. A missing metric means no spend.
fn amount(
    profile: &ProfileName,
    metric: CostMetric,
    metrics: Option<&HashMap<String, MetricValue>>,
) -> Result<Usd, FetchError> {
    match metrics.and_then(|m| m.get(metric.api_name())).and_then(MetricValue::amount) {
        None => Ok(Usd::ZERO),
        Some(text) => Usd::parse(text).map_err(|e| FetchError::bad_data(profile, OP_COST, e.to_string())),
    }
}

fn add(costs: &mut BTreeMap<String, BTreeMap<Date, Usd>>, key: &str, date: Date, amount: Usd) -> Result<(), String> {
    let cell = costs.entry(key.to_owned()).or_default().entry(date).or_insert(Usd::ZERO);
    *cell = cell.checked_add(amount).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(field: FilterField, mode: FilterMode, values: &[&str]) -> Filter {
        let values = values.iter().map(|v| (*v).to_owned()).collect();
        let Ok(f) = Filter::new(field, mode, values) else { panic!("filter valid") };
        f
    }

    #[test]
    fn no_filters_means_no_expression() {
        assert!(filter_expression(&[]).is_none());
    }

    #[test]
    fn one_filter_is_sent_without_and() {
        let f = filter(FilterField::Dimension(Dimension::Service), FilterMode::Include, &["Amazon S3"]);
        let Some(expr) = filter_expression(&[f]) else { panic!("has expression") };
        assert!(expr.and().is_empty());
        let Some(dims) = expr.dimensions() else { panic!("dimension filter") };
        assert_eq!(dims.values(), ["Amazon S3"]);
    }

    #[test]
    fn exclude_wraps_in_not_and_many_filters_use_and() {
        let a = filter(FilterField::Dimension(Dimension::RecordType), FilterMode::Exclude, &["Credit"]);
        let b = filter(FilterField::Dimension(Dimension::Region), FilterMode::Include, &["us-east-1"]);
        let Some(expr) = filter_expression(&[a, b]) else { panic!("has expression") };
        assert_eq!(expr.and().len(), 2);
        assert!(expr.and().iter().any(|e| e.not().is_some()));
    }

    #[test]
    fn empty_tag_value_becomes_absent_match() {
        let Ok(key) = TagKey::new("team") else { panic!("key valid") };
        let only_empty = filter(FilterField::Tag(key.clone()), FilterMode::Include, &[""]);
        let expr = one_filter(&only_empty);
        let Some(tags) = expr.tags() else { panic!("tag filter") };
        assert_eq!(tags.match_options(), [MatchOption::Absent]);

        let mixed = filter(FilterField::Tag(key), FilterMode::Include, &["", "web"]);
        assert_eq!(one_filter(&mixed).or().len(), 2);
    }
}
