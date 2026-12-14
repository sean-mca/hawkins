//! Plain FinOps types for Hawkins.
//!
//! No I/O lives here. Every value is checked when it is built, so a value that exists is valid.

pub mod audit;
pub mod calendar;
pub mod explore;
pub mod export;
pub mod ids;
pub mod money;
pub mod query;
pub mod report;

pub use calendar::{CalendarError, Date, Month};
pub use ids::{AccountId, IdError, ProfileName, Region};
pub use money::{MoneyError, Usd, format_permille};
pub use query::{Preset, QueryBook, QueryError, QueryForm, SavedQuery};
pub use report::{BudgetStatus, CostSummary, CostTrend, MonthCost, ReportError, ServiceCost};
pub use audit::{
    AuditConfig, AuditError, AuditReport, AuditRule, Condition, ConditionDraft, Finding, MAX_PROPERTY_ROWS, MatchMode,
    Operator,
    PropertyInfo, PropertyPath, RegionScope, ResourceSchema, ResourceType, RuleDraft, RuleId, ScanError, ValueKind,
    example_rules, flatten_properties,
};
pub use explore::{
    CostMetric, DateRange, Dimension, ExploreError, ExploreQuery, ExploreResult, Filter, FilterField, FilterMode,
    GroupBy, GroupSeries, Step, TagKey,
};
