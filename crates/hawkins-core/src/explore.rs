//! Cost queries the user builds: group by, filters, date range, step, and cost type.
//!
//! An [`ExploreQuery`] is checked when it is built, so the AWS layer only translates it.
//! An [`ExploreResult`] holds one cost series per group, aligned to the same periods.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use thiserror::Error;

use crate::calendar::{CalendarError, Date};
use crate::money::{MoneyError, Usd};

/// Longest tag key AWS allows.
const MAX_TAG_KEY_LEN: usize = 128;
/// Longest filter value Hawkins accepts.
const MAX_VALUE_LEN: usize = 1024;
/// Most values in one filter.
const MAX_FILTER_VALUES: usize = 100;
/// Most filters in one query.
pub const MAX_FILTERS: usize = 20;
/// Label for a group whose key AWS left empty (for example, resources without the tag).
pub const EMPTY_GROUP: &str = "(none)";

/// Why a query or result could not be built.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ExploreError {
    /// The first day is after the last day.
    #[error("start date {first} is after end date {last}")]
    BackwardsRange {
        /// First day given.
        first: Date,
        /// Last day given.
        last: Date,
    },
    /// The range ends after today. Cost Explorer has no data for the future.
    #[error("end date {last} is after today ({today})")]
    FutureRange {
        /// Last day given.
        last: Date,
        /// Today in UTC.
        today: Date,
    },
    /// A tag key is empty, too long, or has control characters.
    #[error("invalid tag key: {0:?}")]
    TagKey(String),
    /// A filter value is too long or has control characters.
    #[error("invalid filter value: {0:?}")]
    Value(String),
    /// A filter has no values, or too many.
    #[error("a filter needs 1 to {MAX_FILTER_VALUES} values, got {0}")]
    ValueCount(usize),
    /// Too many filters.
    #[error("at most {MAX_FILTERS} filters, got {0}")]
    FilterCount(usize),
    /// The dimension cannot be used to group costs.
    #[error("cost explorer cannot group by {0}")]
    NotGroupable(Dimension),
    /// A date step went out of range.
    #[error(transparent)]
    Calendar(#[from] CalendarError),
    /// A sum overflowed.
    #[error(transparent)]
    Money(#[from] MoneyError),
}

/// A Cost Explorer dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Dimension {
    /// AWS service, such as `Amazon Simple Storage Service`.
    Service,
    /// Region code, such as `us-east-1`.
    Region,
    /// Availability zone, such as `us-east-1a`.
    AvailabilityZone,
    /// Member account in an organization.
    LinkedAccount,
    /// Usage type, such as `USE1-BoxUsage:t3.micro`.
    UsageType,
    /// API operation, such as `RunInstances`.
    Operation,
    /// EC2 instance type, such as `m5.large`.
    InstanceType,
    /// On-demand, reserved, savings plan, or spot.
    PurchaseType,
    /// Usage, credit, refund, tax, and so on.
    RecordType,
    /// Platform, such as `Linux/UNIX`.
    Platform,
    /// Shared or dedicated tenancy.
    Tenancy,
    /// Seller of record, such as `Amazon Web Services, Inc.`.
    LegalEntityName,
    /// AWS or AWS Marketplace.
    BillingEntity,
    /// Instance family, such as `m5`. Filter only.
    InstanceTypeFamily,
    /// Usage type group, such as `EC2: Running Hours`. Filter only.
    UsageTypeGroup,
    /// Database engine. Filter only.
    DatabaseEngine,
    /// Cache engine. Filter only.
    CacheEngine,
    /// Single-AZ or multi-AZ. Filter only.
    DeploymentOption,
    /// Operating system. Filter only.
    OperatingSystem,
}

impl Dimension {
    /// All dimensions, in display order.
    pub const ALL: [Self; 19] = [
        Self::Service,
        Self::Region,
        Self::AvailabilityZone,
        Self::LinkedAccount,
        Self::UsageType,
        Self::Operation,
        Self::InstanceType,
        Self::PurchaseType,
        Self::RecordType,
        Self::Platform,
        Self::Tenancy,
        Self::LegalEntityName,
        Self::BillingEntity,
        Self::InstanceTypeFamily,
        Self::UsageTypeGroup,
        Self::DatabaseEngine,
        Self::CacheEngine,
        Self::DeploymentOption,
        Self::OperatingSystem,
    ];

    /// Name the Cost Explorer API uses.
    #[must_use]
    pub const fn api_name(self) -> &'static str {
        match self {
            Self::Service => "SERVICE",
            Self::Region => "REGION",
            Self::AvailabilityZone => "AZ",
            Self::LinkedAccount => "LINKED_ACCOUNT",
            Self::UsageType => "USAGE_TYPE",
            Self::Operation => "OPERATION",
            Self::InstanceType => "INSTANCE_TYPE",
            Self::PurchaseType => "PURCHASE_TYPE",
            Self::RecordType => "RECORD_TYPE",
            Self::Platform => "PLATFORM",
            Self::Tenancy => "TENANCY",
            Self::LegalEntityName => "LEGAL_ENTITY_NAME",
            Self::BillingEntity => "BILLING_ENTITY",
            Self::InstanceTypeFamily => "INSTANCE_TYPE_FAMILY",
            Self::UsageTypeGroup => "USAGE_TYPE_GROUP",
            Self::DatabaseEngine => "DATABASE_ENGINE",
            Self::CacheEngine => "CACHE_ENGINE",
            Self::DeploymentOption => "DEPLOYMENT_OPTION",
            Self::OperatingSystem => "OPERATING_SYSTEM",
        }
    }

    /// Short label for display.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Service => "Service",
            Self::Region => "Region",
            Self::AvailabilityZone => "Availability zone",
            Self::LinkedAccount => "Account",
            Self::UsageType => "Usage type",
            Self::Operation => "Operation",
            Self::InstanceType => "Instance type",
            Self::PurchaseType => "Purchase type",
            Self::RecordType => "Charge type",
            Self::Platform => "Platform",
            Self::Tenancy => "Tenancy",
            Self::LegalEntityName => "Legal entity",
            Self::BillingEntity => "Billing entity",
            Self::InstanceTypeFamily => "Instance family",
            Self::UsageTypeGroup => "Usage type group",
            Self::DatabaseEngine => "Database engine",
            Self::CacheEngine => "Cache engine",
            Self::DeploymentOption => "Deployment option",
            Self::OperatingSystem => "Operating system",
        }
    }

    /// True if Cost Explorer can group costs by this dimension.
    #[must_use]
    pub const fn is_groupable(self) -> bool {
        !matches!(
            self,
            Self::InstanceTypeFamily
                | Self::UsageTypeGroup
                | Self::DatabaseEngine
                | Self::CacheEngine
                | Self::DeploymentOption
                | Self::OperatingSystem
        )
    }

    /// Finds a dimension by its [`api_name`](Self::api_name).
    #[must_use]
    pub fn from_api_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|d| d.api_name() == name)
    }
}

impl fmt::Display for Dimension {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// A cost allocation tag key, such as `team` or `aws:createdBy`.
///
/// Non-empty, at most 128 characters, no control characters, and no `$`
/// (Cost Explorer uses `$` to join tag keys and values).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TagKey(String);

impl TagKey {
    /// Validates a tag key.
    ///
    /// # Errors
    ///
    /// Returns [`ExploreError::TagKey`] if the key breaks a rule above.
    pub fn new(key: &str) -> Result<Self, ExploreError> {
        let valid = !key.trim().is_empty()
            && key.chars().count() <= MAX_TAG_KEY_LEN
            && !key.chars().any(|c| c.is_control() || c == '$');
        if valid { Ok(Self(key.to_owned())) } else { Err(ExploreError::TagKey(key.to_owned())) }
    }

    /// The key as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TagKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What costs are grouped by.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GroupBy {
    /// No grouping: one total series.
    Total,
    /// A dimension that [`Dimension::is_groupable`].
    Dimension(Dimension),
    /// A tag key. Costs without the tag fall into [`EMPTY_GROUP`].
    Tag(TagKey),
}

impl GroupBy {
    /// Groups by a dimension.
    ///
    /// # Errors
    ///
    /// Returns [`ExploreError::NotGroupable`] for a filter-only dimension.
    pub fn dimension(dimension: Dimension) -> Result<Self, ExploreError> {
        if dimension.is_groupable() {
            Ok(Self::Dimension(dimension))
        } else {
            Err(ExploreError::NotGroupable(dimension))
        }
    }
}

impl fmt::Display for GroupBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Total => f.write_str("Total"),
            Self::Dimension(d) => f.write_str(d.label()),
            Self::Tag(key) => write!(f, "Tag: {key}"),
        }
    }
}

/// Which cost Cost Explorer reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[non_exhaustive]
pub enum CostMetric {
    /// What was charged when it was used. Matches most invoices.
    #[default]
    Unblended,
    /// Upfront and recurring reservation fees spread over the period they cover.
    Amortized,
    /// Averaged rates across an organization's accounts.
    Blended,
    /// Unblended cost after discounts.
    NetUnblended,
    /// Amortized cost after discounts.
    NetAmortized,
}

impl CostMetric {
    /// All metrics, in display order.
    pub const ALL: [Self; 5] = [Self::Unblended, Self::Amortized, Self::Blended, Self::NetUnblended, Self::NetAmortized];

    /// Name the Cost Explorer API uses.
    #[must_use]
    pub const fn api_name(self) -> &'static str {
        match self {
            Self::Unblended => "UnblendedCost",
            Self::Amortized => "AmortizedCost",
            Self::Blended => "BlendedCost",
            Self::NetUnblended => "NetUnblendedCost",
            Self::NetAmortized => "NetAmortizedCost",
        }
    }

    /// Short label for display.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unblended => "Unblended",
            Self::Amortized => "Amortized",
            Self::Blended => "Blended",
            Self::NetUnblended => "Net unblended",
            Self::NetAmortized => "Net amortized",
        }
    }

    /// Finds a metric by its [`api_name`](Self::api_name).
    #[must_use]
    pub fn from_api_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.api_name() == name)
    }
}

/// Size of each period in the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[non_exhaustive]
pub enum Step {
    /// One period per day.
    Daily,
    /// One period per calendar month.
    #[default]
    Monthly,
}

impl Step {
    /// Both steps.
    pub const ALL: [Self; 2] = [Self::Daily, Self::Monthly];

    /// Name the Cost Explorer API uses.
    #[must_use]
    pub const fn api_name(self) -> &'static str {
        match self {
            Self::Daily => "DAILY",
            Self::Monthly => "MONTHLY",
        }
    }

    /// Short label for display.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Daily => "Daily",
            Self::Monthly => "Monthly",
        }
    }

    /// The step with this [`Self::api_name`].
    #[must_use]
    pub fn from_api_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.api_name() == name)
    }
}

/// An inclusive range of UTC days, ending no later than today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateRange {
    first: Date,
    last: Date,
}

impl DateRange {
    /// Builds a range from `first` to `last`, both included.
    ///
    /// # Errors
    ///
    /// Returns [`ExploreError::BackwardsRange`] if `first > last`, or
    /// [`ExploreError::FutureRange`] if `last` is after `today`.
    pub fn new(first: Date, last: Date, today: Date) -> Result<Self, ExploreError> {
        if first > last {
            return Err(ExploreError::BackwardsRange { first, last });
        }
        if last > today {
            return Err(ExploreError::FutureRange { last, today });
        }
        Ok(Self { first, last })
    }

    /// The last `days` days, ending today.
    ///
    /// # Errors
    ///
    /// Returns [`ExploreError::Calendar`] if the start falls before 1970.
    pub fn last_days(days: u64, today: Date) -> Result<Self, ExploreError> {
        let first = today.minus_days(days.saturating_sub(1))?;
        Self::new(first, today, today)
    }

    /// First day, included.
    #[must_use]
    pub const fn first(self) -> Date {
        self.first
    }

    /// Last day, included.
    #[must_use]
    pub const fn last(self) -> Date {
        self.last
    }

    /// The day after [`last`](Self::last), the exclusive end Cost Explorer expects.
    ///
    /// # Errors
    ///
    /// Returns [`ExploreError::Calendar`] after 9999-12-31.
    pub fn end_exclusive(self) -> Result<Date, ExploreError> {
        Ok(self.last.next_day()?)
    }

    /// Number of days, at least 1.
    #[must_use]
    pub fn days(self) -> u64 {
        self.last.days_since(self.first).unwrap_or(0) + 1
    }
}

impl fmt::Display for DateRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} to {}", self.first, self.last)
    }
}

/// What a filter matches on.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FilterField {
    /// A dimension value.
    Dimension(Dimension),
    /// A tag value. An empty value matches costs without the tag.
    Tag(TagKey),
}

impl fmt::Display for FilterField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dimension(d) => f.write_str(d.label()),
            Self::Tag(key) => write!(f, "Tag: {key}"),
        }
    }
}

/// Keep only matching costs, or drop them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum FilterMode {
    /// Keep only costs that match one of the values.
    #[default]
    Include,
    /// Drop costs that match any of the values.
    Exclude,
}

impl FilterMode {
    /// Short label for display.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Include => "is",
            Self::Exclude => "is not",
        }
    }
}

/// One filter: a field, a mode, and the values it matches.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Filter {
    field: FilterField,
    mode: FilterMode,
    values: BTreeSet<String>,
}

impl Filter {
    /// Builds a filter.
    ///
    /// # Errors
    ///
    /// Returns [`ExploreError::ValueCount`] for no values or more than 100, and
    /// [`ExploreError::Value`] for a value that is too long, has control characters, or is
    /// empty on a dimension (only tags have empty values).
    pub fn new(field: FilterField, mode: FilterMode, values: BTreeSet<String>) -> Result<Self, ExploreError> {
        if values.is_empty() || values.len() > MAX_FILTER_VALUES {
            return Err(ExploreError::ValueCount(values.len()));
        }
        let empty_ok = matches!(field, FilterField::Tag(_));
        if let Some(bad) = values.iter().find(|v| {
            v.chars().count() > MAX_VALUE_LEN || v.chars().any(char::is_control) || (v.is_empty() && !empty_ok)
        }) {
            return Err(ExploreError::Value(bad.clone()));
        }
        Ok(Self { field, mode, values })
    }

    /// What the filter matches on.
    #[must_use]
    pub const fn field(&self) -> &FilterField {
        &self.field
    }

    /// Include or exclude.
    #[must_use]
    pub const fn mode(&self) -> FilterMode {
        self.mode
    }

    /// Values matched, sorted.
    #[must_use]
    pub const fn values(&self) -> &BTreeSet<String> {
        &self.values
    }
}

impl fmt::Display for Filter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} ", self.field, self.mode.label())?;
        for (i, value) in self.values.iter().enumerate() {
            if i > 0 {
                f.write_str(" or ")?;
            }
            f.write_str(if value.is_empty() { EMPTY_GROUP } else { value })?;
        }
        Ok(())
    }
}

/// A full cost query.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExploreQuery {
    range: DateRange,
    step: Step,
    metric: CostMetric,
    group_by: GroupBy,
    filters: Vec<Filter>,
}

impl ExploreQuery {
    /// Builds a query. Filters are sorted and duplicates dropped, so equal queries compare equal.
    ///
    /// # Errors
    ///
    /// Returns [`ExploreError::FilterCount`] for more than 20 filters.
    pub fn new(
        range: DateRange,
        step: Step,
        metric: CostMetric,
        group_by: GroupBy,
        filters: Vec<Filter>,
    ) -> Result<Self, ExploreError> {
        let filters: Vec<Filter> = filters.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
        if filters.len() > MAX_FILTERS {
            return Err(ExploreError::FilterCount(filters.len()));
        }
        Ok(Self { range, step, metric, group_by, filters })
    }

    /// Days covered.
    #[must_use]
    pub const fn range(&self) -> DateRange {
        self.range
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

    /// Filters, sorted. All must match.
    #[must_use]
    pub fn filters(&self) -> &[Filter] {
        &self.filters
    }
}

/// Cost of one group in every period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupSeries {
    key: String,
    amounts: Vec<Usd>,
    total: Usd,
}

impl GroupSeries {
    /// Group name, or [`EMPTY_GROUP`].
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Cost per period, aligned with [`ExploreResult::periods`].
    #[must_use]
    pub fn amounts(&self) -> &[Usd] {
        &self.amounts
    }

    /// Cost over the whole range.
    #[must_use]
    pub const fn total(&self) -> Usd {
        self.total
    }
}

/// Result of an [`ExploreQuery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExploreResult {
    periods: Vec<Date>,
    period_totals: Vec<Usd>,
    groups: Vec<GroupSeries>,
    total: Usd,
}

impl ExploreResult {
    /// Builds a result from costs keyed by group then period start.
    ///
    /// Every period in `periods` appears in every group (zero when missing). An empty
    /// group key becomes [`EMPTY_GROUP`]. Costs for a period not in `periods` are ignored.
    /// Groups are sorted by total, highest first, then by name.
    ///
    /// # Errors
    ///
    /// Returns [`ExploreError::Money`] if a sum overflows.
    pub fn new(periods: &BTreeSet<Date>, costs: &BTreeMap<String, BTreeMap<Date, Usd>>) -> Result<Self, ExploreError> {
        let periods: Vec<Date> = periods.iter().copied().collect();
        let mut merged: BTreeMap<&str, BTreeMap<Date, Usd>> = BTreeMap::new();
        for (key, cells) in costs {
            let key = if key.trim().is_empty() { EMPTY_GROUP } else { key.as_str() };
            let slot = merged.entry(key).or_default();
            for (date, amount) in cells {
                let cell = slot.entry(*date).or_insert(Usd::ZERO);
                *cell = cell.checked_add(*amount)?;
            }
        }

        let mut groups = Vec::with_capacity(merged.len());
        for (key, cells) in merged {
            let amounts: Vec<Usd> = periods.iter().map(|p| cells.get(p).copied().unwrap_or(Usd::ZERO)).collect();
            let total = Usd::sum(amounts.iter().copied())?;
            groups.push(GroupSeries { key: key.to_owned(), amounts, total });
        }
        groups.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.key.cmp(&b.key)));

        let mut period_totals = vec![Usd::ZERO; periods.len()];
        for group in &groups {
            for (slot, amount) in period_totals.iter_mut().zip(&group.amounts) {
                *slot = slot.checked_add(*amount)?;
            }
        }
        let total = Usd::sum(period_totals.iter().copied())?;
        Ok(Self { periods, period_totals, groups, total })
    }

    /// Start day of each period, oldest first.
    #[must_use]
    pub fn periods(&self) -> &[Date] {
        &self.periods
    }

    /// Total cost per period, aligned with [`periods`](Self::periods).
    #[must_use]
    pub fn period_totals(&self) -> &[Usd] {
        &self.period_totals
    }

    /// Groups, highest total first.
    #[must_use]
    pub fn groups(&self) -> &[GroupSeries] {
        &self.groups
    }

    /// Cost over the whole range.
    #[must_use]
    pub const fn total(&self) -> Usd {
        self.total
    }

    /// Adds several results together, such as the same query run on several accounts.
    /// Groups with the same key are summed; periods are the union of all periods.
    ///
    /// # Errors
    ///
    /// Returns [`ExploreError::Money`] if a sum overflows.
    pub fn combined<'a>(results: impl IntoIterator<Item = &'a Self>) -> Result<Self, ExploreError> {
        let mut periods = BTreeSet::new();
        let mut costs: BTreeMap<String, BTreeMap<Date, Usd>> = BTreeMap::new();
        for result in results {
            periods.extend(result.periods.iter().copied());
            for group in &result.groups {
                let cells = costs.entry(group.key.clone()).or_default();
                for (date, amount) in result.periods.iter().zip(&group.amounts) {
                    let cell = cells.entry(*date).or_insert(Usd::ZERO);
                    *cell = cell.checked_add(*amount)?;
                }
            }
        }
        Self::new(&periods, &costs)
    }

    /// Highest period total, or zero.
    #[must_use]
    pub fn peak(&self) -> Usd {
        self.period_totals.iter().copied().max().unwrap_or(Usd::ZERO)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(d: u8) -> Date {
        let Ok(date) = Date::new(2026, 12, d) else { panic!("fixture date valid") };
        date
    }

    fn usd(dollars: i64) -> Usd {
        Usd::from_micros(dollars * 1_000_000)
    }

    #[test]
    fn combined_results_sum_matching_groups() {
        let periods = BTreeSet::from([day(1), day(2)]);
        let one = BTreeMap::from([("EC2".to_owned(), BTreeMap::from([(day(1), usd(3))]))]);
        let two = BTreeMap::from([
            ("EC2".to_owned(), BTreeMap::from([(day(1), usd(2)), (day(2), usd(1))])),
            ("S3".to_owned(), BTreeMap::from([(day(2), usd(4))])),
        ]);
        let (Ok(a), Ok(b)) = (ExploreResult::new(&periods, &one), ExploreResult::new(&periods, &two)) else {
            panic!("results build")
        };
        let Ok(sum) = ExploreResult::combined([&a, &b]) else { panic!("combines") };
        assert_eq!(sum.total(), usd(10));
        let Some(ec2) = sum.groups().first() else { panic!("has groups") };
        assert_eq!((ec2.key(), ec2.amounts()), ("EC2", [usd(5), usd(1)].as_slice()));
    }

    #[test]
    fn range_rejects_backwards_and_future() {
        assert!(matches!(DateRange::new(day(5), day(4), day(10)), Err(ExploreError::BackwardsRange { .. })));
        assert!(matches!(DateRange::new(day(1), day(11), day(10)), Err(ExploreError::FutureRange { .. })));
        let Ok(range) = DateRange::new(day(1), day(10), day(10)) else { panic!("range valid") };
        assert_eq!(range.days(), 10);
        assert_eq!(range.end_exclusive(), Ok(day(11)));
    }

    #[test]
    fn last_days_ends_today() {
        let Ok(range) = DateRange::last_days(7, day(14)) else { panic!("range valid") };
        assert_eq!((range.first(), range.last()), (day(8), day(14)));
    }

    #[test]
    fn tag_keys_and_filter_values_are_checked() {
        assert!(TagKey::new("team").is_ok());
        assert!(TagKey::new(" ").is_err());
        assert!(TagKey::new("a$b").is_err());
        let Ok(team) = TagKey::new("team") else { panic!("key valid") };

        let one = |v: &str| BTreeSet::from([v.to_owned()]);
        assert!(Filter::new(FilterField::Tag(team), FilterMode::Include, one("")).is_ok());
        assert!(Filter::new(FilterField::Dimension(Dimension::Service), FilterMode::Include, one("")).is_err());
        assert!(Filter::new(FilterField::Dimension(Dimension::Service), FilterMode::Exclude, BTreeSet::new()).is_err());
    }

    #[test]
    fn filter_only_dimensions_cannot_group() {
        assert!(GroupBy::dimension(Dimension::Service).is_ok());
        assert_eq!(
            GroupBy::dimension(Dimension::OperatingSystem),
            Err(ExploreError::NotGroupable(Dimension::OperatingSystem))
        );
    }

    #[test]
    fn query_sorts_and_dedups_filters() {
        let Ok(range) = DateRange::new(day(1), day(2), day(2)) else { panic!("range valid") };
        let make = |d, v: &str| Filter::new(FilterField::Dimension(d), FilterMode::Include, BTreeSet::from([v.to_owned()]));
        let (Ok(a), Ok(b)) = (make(Dimension::Region, "us-east-1"), make(Dimension::Service, "EC2")) else {
            panic!("filters valid")
        };
        let q1 = ExploreQuery::new(range, Step::Daily, CostMetric::Unblended, GroupBy::Total, vec![b.clone(), a.clone(), b.clone()]);
        let q2 = ExploreQuery::new(range, Step::Daily, CostMetric::Unblended, GroupBy::Total, vec![a, b]);
        let (Ok(q1), Ok(q2)) = (q1, q2) else { panic!("queries valid") };
        assert_eq!(q1, q2);
        assert_eq!(q1.filters().len(), 2);
    }

    #[test]
    fn result_fills_gaps_merges_empty_keys_and_sorts() {
        let periods = BTreeSet::from([day(1), day(2), day(3)]);
        let costs = BTreeMap::from([
            ("S3".to_owned(), BTreeMap::from([(day(2), usd(5))])),
            ("EC2".to_owned(), BTreeMap::from([(day(1), usd(10)), (day(3), usd(10)), (day(9), usd(99))])),
            (String::new(), BTreeMap::from([(day(1), usd(1))])),
            (" ".to_owned(), BTreeMap::from([(day(1), usd(1))])),
        ]);
        let Ok(result) = ExploreResult::new(&periods, &costs) else { panic!("result builds") };

        let keys: Vec<&str> = result.groups().iter().map(GroupSeries::key).collect();
        assert_eq!(keys, ["EC2", "S3", EMPTY_GROUP]);
        let Some(ec2) = result.groups().first() else { panic!("has groups") };
        assert_eq!(ec2.amounts(), [usd(10), Usd::ZERO, usd(10)]);
        assert_eq!(result.period_totals(), [usd(12), usd(5), usd(10)]);
        assert_eq!(result.total(), usd(27));
        assert_eq!(result.peak(), usd(12));
    }
}
