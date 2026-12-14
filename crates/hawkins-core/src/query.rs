//! Saved Explore queries.
//!
//! A [`QueryForm`] is what the user set up in Explore: a date preset (or fixed dates), the
//! step, the cost type, the grouping, and the filters. Presets stay relative, so a saved
//! "Last 30 days" query always means the 30 days before the day it runs.
//!
//! A [`QueryBook`] is every saved query plus the one that opens first. It is stored as
//! `{"version":1,"default":"name","queries":[...]}` and read through the same checks as
//! hand-built values.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::calendar::{CalendarError, Date, Month};
use crate::explore::{
    CostMetric, DateRange, Dimension, ExploreError, ExploreQuery, Filter, FilterField, FilterMode, GroupBy,
    MAX_FILTERS, Step, TagKey,
};

/// File format version.
const BOOK_VERSION: u32 = 1;
/// Most saved queries.
pub const MAX_QUERIES: usize = 200;
/// Longest query name, in characters.
pub const MAX_NAME_LEN: usize = 80;
/// Group text meaning "no grouping".
const TOTAL: &str = "total";
/// Prefix of group and filter text for a tag.
const TAG_PREFIX: &str = "tag:";
const MODE_IS: &str = "is";
const MODE_IS_NOT: &str = "is_not";

/// Why a saved query could not be built or read.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum QueryError {
    /// The file is from a newer Hawkins.
    #[error("unknown saved query file version {0}")]
    UnknownVersion(u32),
    /// A name is empty, too long, or has control characters.
    #[error("a query name needs 1 to {MAX_NAME_LEN} characters and no control characters")]
    Name,
    /// Two queries have the same name.
    #[error("there is already a query named {0:?}")]
    DuplicateName(String),
    /// The default names no saved query.
    #[error("the default query {0:?} is not saved")]
    UnknownDefault(String),
    /// Too many saved queries.
    #[error("at most {MAX_QUERIES} saved queries")]
    TooMany,
    /// A date preset key is unknown.
    #[error("unknown date range {0:?}")]
    Preset(String),
    /// Custom dates are missing or backwards.
    #[error("custom dates need a start and an end, start first")]
    CustomDates,
    /// A step name is unknown.
    #[error("unknown step {0:?}")]
    Step(String),
    /// A cost type name is unknown.
    #[error("unknown cost type {0:?}")]
    Metric(String),
    /// A group or filter field is unknown.
    #[error("unknown field {0:?}")]
    Field(String),
    /// A filter mode is unknown.
    #[error("unknown filter mode {0:?}, use \"is\" or \"is_not\"")]
    Mode(String),
    /// A query part is not valid.
    #[error(transparent)]
    Explore(#[from] ExploreError),
    /// A date is not valid.
    #[error(transparent)]
    Calendar(#[from] CalendarError),
}

/// Quick date ranges. Each one is relative to the day the query runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Preset {
    /// Today and the 6 days before.
    Last7Days,
    /// Today and the 29 days before.
    Last30Days,
    /// The 1st of this month to today.
    ThisMonth,
    /// All of last month.
    LastMonth,
    /// This month and the 2 before.
    Last3Months,
    /// This month and the 5 before.
    Last6Months,
    /// This month and the 11 before.
    Last12Months,
    /// January 1st to today.
    YearToDate,
    /// Fixed dates.
    Custom,
}

impl Preset {
    /// Every preset, in menu order.
    pub const ALL: [Self; 9] = [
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

    /// Text for menus.
    #[must_use]
    pub const fn label(self) -> &'static str {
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

    /// Stable key used in the saved file.
    #[must_use]
    pub const fn key(self) -> &'static str {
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

    /// The preset with this [`Self::key`].
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    /// First and last day, both included. `None` for [`Preset::Custom`].
    #[must_use]
    pub fn days(self, today: Date) -> Option<(Date, Date)> {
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
    #[must_use]
    pub const fn step(self) -> Step {
        match self {
            Self::Last7Days | Self::Last30Days | Self::ThisMonth | Self::LastMonth => Step::Daily,
            _ => Step::Monthly,
        }
    }
}

/// Everything set up in Explore. Filters are sorted and duplicates dropped, so equal forms
/// compare equal.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct QueryForm {
    preset: Preset,
    /// Set only for [`Preset::Custom`].
    custom: Option<(Date, Date)>,
    step: Step,
    metric: CostMetric,
    group_by: GroupBy,
    filters: Vec<Filter>,
}

impl QueryForm {
    /// Builds a form. `custom` is used only with [`Preset::Custom`], and is required then.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::CustomDates`] for missing or backwards custom dates, and
    /// [`QueryError::Explore`] for more than [`MAX_FILTERS`] filters.
    pub fn new(
        preset: Preset,
        custom: Option<(Date, Date)>,
        step: Step,
        metric: CostMetric,
        group_by: GroupBy,
        filters: Vec<Filter>,
    ) -> Result<Self, QueryError> {
        let custom = match (preset, custom) {
            (Preset::Custom, Some((first, last))) if first <= last => Some((first, last)),
            (Preset::Custom, _) => return Err(QueryError::CustomDates),
            _ => None,
        };
        let filters: Vec<Filter> = filters.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
        if filters.len() > MAX_FILTERS {
            return Err(ExploreError::FilterCount(filters.len()).into());
        }
        Ok(Self { preset, custom, step, metric, group_by, filters })
    }

    /// The date preset.
    #[must_use]
    pub const fn preset(&self) -> Preset {
        self.preset
    }

    /// First and last day on `today`.
    #[must_use]
    pub fn days(&self, today: Date) -> Option<(Date, Date)> {
        self.custom.or_else(|| self.preset.days(today))
    }

    /// Period size.
    #[must_use]
    pub const fn step(&self) -> Step {
        self.step
    }

    /// Cost type.
    #[must_use]
    pub const fn metric(&self) -> CostMetric {
        self.metric
    }

    /// Grouping.
    #[must_use]
    pub const fn group_by(&self) -> &GroupBy {
        &self.group_by
    }

    /// Filters, sorted.
    #[must_use]
    pub fn filters(&self) -> &[Filter] {
        &self.filters
    }

    /// The query to run on `today`.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::Explore`] if fixed dates end after today.
    pub fn to_query(&self, today: Date) -> Result<ExploreQuery, QueryError> {
        let (first, last) = self.days(today).ok_or(QueryError::CustomDates)?;
        let range = DateRange::new(first, last, today)?;
        Ok(ExploreQuery::new(range, self.step, self.metric, self.group_by.clone(), self.filters.clone())?)
    }
}

/// A form saved under a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedQuery {
    name: String,
    form: QueryForm,
}

impl SavedQuery {
    /// Names a form. The name is trimmed.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::Name`] for an empty, too long, or control-character name.
    pub fn new(name: &str, form: QueryForm) -> Result<Self, QueryError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_LEN || name.chars().any(char::is_control) {
            return Err(QueryError::Name);
        }
        Ok(Self { name: name.to_owned(), form })
    }

    /// The name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The saved form.
    #[must_use]
    pub const fn form(&self) -> &QueryForm {
        &self.form
    }
}

/// Every saved query, sorted by name, and the one that opens first.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "RawBook", into = "RawBook")]
pub struct QueryBook {
    queries: Vec<SavedQuery>,
    default: Option<String>,
}

impl QueryBook {
    /// Builds a book.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::DuplicateName`], [`QueryError::TooMany`], or
    /// [`QueryError::UnknownDefault`].
    pub fn new(mut queries: Vec<SavedQuery>, default: Option<String>) -> Result<Self, QueryError> {
        if queries.len() > MAX_QUERIES {
            return Err(QueryError::TooMany);
        }
        queries.sort_by(|a, b| a.name.cmp(&b.name));
        if let Some(pair) = queries.windows(2).find(|w| matches!(w, [a, b] if a.name == b.name)) {
            let name = pair.first().map(|q| q.name.clone()).unwrap_or_default();
            return Err(QueryError::DuplicateName(name));
        }
        if let Some(name) = &default
            && !queries.iter().any(|q| &q.name == name)
        {
            return Err(QueryError::UnknownDefault(name.clone()));
        }
        Ok(Self { queries, default })
    }

    /// Saved queries, sorted by name.
    #[must_use]
    pub fn queries(&self) -> &[SavedQuery] {
        &self.queries
    }

    /// The query named `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&SavedQuery> {
        self.queries.iter().find(|q| q.name == name)
    }

    /// The name of the query that opens first.
    #[must_use]
    pub fn default_name(&self) -> Option<&str> {
        self.default.as_deref()
    }

    /// The query that opens first.
    #[must_use]
    pub fn default_query(&self) -> Option<&SavedQuery> {
        self.default.as_deref().and_then(|name| self.get(name))
    }

    /// A copy with `query` added, or replacing the saved one of the same name.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::TooMany`] when the book is full.
    pub fn with_query(&self, query: SavedQuery) -> Result<Self, QueryError> {
        let mut queries: Vec<SavedQuery> = self.queries.iter().filter(|q| q.name != query.name).cloned().collect();
        queries.push(query);
        Self::new(queries, self.default.clone())
    }

    /// A copy without the query named `name`. If it was the default, there is no default.
    #[must_use]
    pub fn without(&self, name: &str) -> Self {
        Self {
            queries: self.queries.iter().filter(|q| q.name != name).cloned().collect(),
            default: self.default.clone().filter(|d| d != name),
        }
    }

    /// A copy with `name` as the default, or no default.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::UnknownDefault`] if no query has that name.
    pub fn with_default(&self, name: Option<&str>) -> Result<Self, QueryError> {
        Self::new(self.queries.clone(), name.map(str::to_owned))
    }
}

/// Group text: `total`, `tag:KEY`, or a dimension API name.
#[must_use]
pub fn group_text(group: &GroupBy) -> String {
    match group {
        GroupBy::Total => TOTAL.to_owned(),
        GroupBy::Dimension(d) => d.api_name().to_owned(),
        GroupBy::Tag(key) => format!("{TAG_PREFIX}{key}"),
    }
}

/// Reads [`group_text`].
///
/// # Errors
///
/// Returns [`QueryError::Field`] for unknown text, and [`QueryError::Explore`] for a bad tag
/// key or a dimension that cannot group.
pub fn parse_group(text: &str) -> Result<GroupBy, QueryError> {
    if text == TOTAL {
        return Ok(GroupBy::Total);
    }
    if let Some(key) = text.strip_prefix(TAG_PREFIX) {
        return Ok(GroupBy::Tag(TagKey::new(key)?));
    }
    let dimension = Dimension::from_api_name(text).ok_or_else(|| QueryError::Field(text.to_owned()))?;
    Ok(GroupBy::dimension(dimension)?)
}

/// Filter field text: `tag:KEY` or a dimension API name.
#[must_use]
pub fn field_text(field: &FilterField) -> String {
    match field {
        FilterField::Dimension(d) => d.api_name().to_owned(),
        FilterField::Tag(key) => format!("{TAG_PREFIX}{key}"),
    }
}

/// Reads [`field_text`].
///
/// # Errors
///
/// Returns [`QueryError::Field`] for unknown text and [`QueryError::Explore`] for a bad tag key.
pub fn parse_field(text: &str) -> Result<FilterField, QueryError> {
    if let Some(key) = text.strip_prefix(TAG_PREFIX) {
        return Ok(FilterField::Tag(TagKey::new(key)?));
    }
    Dimension::from_api_name(text).map(FilterField::Dimension).ok_or_else(|| QueryError::Field(text.to_owned()))
}

/// The saved file. Only used to read and write [`QueryBook`].
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBook {
    version: u32,
    #[serde(default)]
    default: Option<String>,
    #[serde(default)]
    queries: Vec<RawQuery>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawQuery {
    name: String,
    /// A [`Preset::key`].
    dates: String,
    /// Fixed dates, `YYYY-MM-DD`, for `custom` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    step: String,
    metric: String,
    group: String,
    #[serde(default)]
    filters: Vec<RawFilter>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFilter {
    field: String,
    /// `is` or `is_not`.
    mode: String,
    values: Vec<String>,
}

impl TryFrom<RawFilter> for Filter {
    type Error = QueryError;

    fn try_from(raw: RawFilter) -> Result<Self, Self::Error> {
        let mode = match raw.mode.as_str() {
            MODE_IS => FilterMode::Include,
            MODE_IS_NOT => FilterMode::Exclude,
            other => return Err(QueryError::Mode(other.to_owned())),
        };
        Ok(Self::new(parse_field(&raw.field)?, mode, raw.values.into_iter().collect())?)
    }
}

impl TryFrom<RawQuery> for SavedQuery {
    type Error = QueryError;

    fn try_from(raw: RawQuery) -> Result<Self, Self::Error> {
        let preset = Preset::from_key(&raw.dates).ok_or_else(|| QueryError::Preset(raw.dates.clone()))?;
        let custom = match (raw.from.as_deref(), raw.to.as_deref()) {
            (Some(a), Some(b)) => Some((Date::parse_iso(a)?, Date::parse_iso(b)?)),
            _ => None,
        };
        let step = Step::from_api_name(&raw.step).ok_or_else(|| QueryError::Step(raw.step.clone()))?;
        let metric = CostMetric::from_api_name(&raw.metric).ok_or_else(|| QueryError::Metric(raw.metric.clone()))?;
        let group = parse_group(&raw.group)?;
        let filters = raw.filters.into_iter().map(Filter::try_from).collect::<Result<Vec<_>, _>>()?;
        Self::new(&raw.name, QueryForm::new(preset, custom, step, metric, group, filters)?)
    }
}

impl From<&SavedQuery> for RawQuery {
    fn from(q: &SavedQuery) -> Self {
        let form = &q.form;
        Self {
            name: q.name.clone(),
            dates: form.preset.key().to_owned(),
            from: form.custom.map(|(a, _)| a.to_string()),
            to: form.custom.map(|(_, b)| b.to_string()),
            step: form.step.api_name().to_owned(),
            metric: form.metric.api_name().to_owned(),
            group: group_text(&form.group_by),
            filters: form
                .filters
                .iter()
                .map(|f| RawFilter {
                    field: field_text(f.field()),
                    mode: if f.mode() == FilterMode::Exclude { MODE_IS_NOT } else { MODE_IS }.to_owned(),
                    values: f.values().iter().cloned().collect(),
                })
                .collect(),
        }
    }
}

impl TryFrom<RawBook> for QueryBook {
    type Error = QueryError;

    fn try_from(raw: RawBook) -> Result<Self, Self::Error> {
        if raw.version != BOOK_VERSION {
            return Err(QueryError::UnknownVersion(raw.version));
        }
        let queries = raw.queries.into_iter().map(SavedQuery::try_from).collect::<Result<Vec<_>, _>>()?;
        Self::new(queries, raw.default)
    }
}

impl From<QueryBook> for RawBook {
    fn from(book: QueryBook) -> Self {
        Self { version: BOOK_VERSION, default: book.default, queries: book.queries.iter().map(RawQuery::from).collect() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u8, d: u8) -> Date {
        let Ok(date) = Date::new(y, m, d) else { panic!("fixture date valid") };
        date
    }

    fn form(preset: Preset) -> QueryForm {
        let Ok(filter) = Filter::new(
            FilterField::Dimension(Dimension::Service),
            FilterMode::Exclude,
            BTreeSet::from(["Tax".to_owned()]),
        ) else {
            panic!("filter valid")
        };
        let Ok(form) = QueryForm::new(preset, None, preset.step(), CostMetric::Amortized, GroupBy::Total, vec![filter])
        else {
            panic!("form valid")
        };
        form
    }

    #[test]
    fn last_month_preset_covers_the_whole_month() {
        let Some((a, b)) = Preset::LastMonth.days(date(2026, 3, 14)) else { panic!("preset has days") };
        assert_eq!((a, b), (date(2026, 2, 1), date(2026, 2, 28)));
    }

    #[test]
    fn month_presets_start_on_the_first() {
        let today = date(2026, 12, 14);
        assert_eq!(Preset::Last3Months.days(today), Some((date(2026, 10, 1), today)));
        assert_eq!(Preset::YearToDate.days(today).map(|d| d.0), Some(date(2026, 1, 1)));
        assert!(Preset::Custom.days(today).is_none());
    }

    #[test]
    fn custom_dates_are_required_only_for_custom() {
        let range = Some((date(2026, 1, 5), date(2026, 1, 1)));
        let build = |preset, custom| QueryForm::new(preset, custom, Step::Daily, CostMetric::Unblended, GroupBy::Total, vec![]);
        assert_eq!(build(Preset::Custom, None), Err(QueryError::CustomDates));
        assert_eq!(build(Preset::Custom, range), Err(QueryError::CustomDates), "backwards");
        let Ok(relative) = build(Preset::Last7Days, range) else { panic!("custom ignored") };
        assert_eq!(relative, form_without_filters(Preset::Last7Days));
    }

    fn form_without_filters(preset: Preset) -> QueryForm {
        let Ok(f) = QueryForm::new(preset, None, Step::Daily, CostMetric::Unblended, GroupBy::Total, vec![]) else {
            panic!("valid")
        };
        f
    }

    #[test]
    fn book_round_trips_through_json() {
        let Ok(a) = SavedQuery::new(" Tax-free ", form(Preset::Last6Months)) else { panic!("valid") };
        assert_eq!(a.name(), "Tax-free", "names are trimmed");
        let Ok(tagged) = parse_group("tag:team") else { panic!("tag group valid") };
        let Ok(custom) =
            QueryForm::new(Preset::Custom, Some((date(2026, 1, 1), date(2026, 1, 31))), Step::Daily, CostMetric::Blended, tagged, vec![])
        else {
            panic!("valid")
        };
        let Ok(b) = SavedQuery::new("January by team", custom) else { panic!("valid") };
        let Ok(book) = QueryBook::new(vec![a, b], Some("Tax-free".to_owned())) else { panic!("valid") };
        let Ok(text) = serde_json::to_string(&book) else { panic!("encodes") };
        let back: Result<QueryBook, _> = serde_json::from_str(&text);
        assert_eq!(back.ok(), Some(book.clone()));
        assert_eq!(book.queries().first().map(SavedQuery::name), Some("January by team"), "sorted by name");
        assert_eq!(book.default_query().map(SavedQuery::name), Some("Tax-free"));
        assert_eq!(book.without("Tax-free").default_name(), None, "deleting the default clears it");
    }

    #[test]
    fn bad_books_are_refused() {
        let bad = [
            r#"{"version":2}"#,
            r#"{"version":1,"default":"x"}"#,
            r#"{"version":1,"extra":true}"#,
            r#"{"version":1,"queries":[{"name":"a","dates":"30d","step":"DAILY","metric":"UnblendedCost","group":"nope"}]}"#,
            r#"{"version":1,"queries":[{"name":"a","dates":"30d","step":"DAILY","metric":"UnblendedCost","group":"total"},{"name":"a","dates":"7d","step":"DAILY","metric":"UnblendedCost","group":"total"}]}"#,
        ];
        for text in bad {
            assert!(serde_json::from_str::<QueryBook>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn relative_queries_follow_the_day_they_run() {
        let f = form(Preset::Last7Days);
        let Ok(q) = f.to_query(date(2026, 12, 14)) else { panic!("builds") };
        assert_eq!((q.range().first(), q.range().last()), (date(2026, 12, 8), date(2026, 12, 14)));
        assert_eq!(q.filters(), f.filters());
    }
}
