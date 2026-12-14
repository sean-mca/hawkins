//! Cost summaries, trends, and budgets for one AWS account.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use crate::calendar::Month;
use crate::ids::AccountId;
use crate::money::{MoneyError, Usd};

/// Why a report could not be built.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ReportError {
    /// A money sum overflowed.
    #[error(transparent)]
    Money(#[from] MoneyError),
    /// A required text field was empty.
    #[error("empty {0}")]
    Empty(&'static str),
}

/// Cost of one AWS service in the current and the last month.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceCost {
    service: String,
    current: Usd,
    last: Usd,
}

impl ServiceCost {
    /// Service name as Cost Explorer reports it, for example `Amazon Elastic Compute Cloud - Compute`.
    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }

    /// Cost so far this month.
    #[must_use]
    pub const fn current(&self) -> Usd {
        self.current
    }

    /// Cost for all of last month.
    #[must_use]
    pub const fn last(&self) -> Usd {
        self.last
    }
}

/// One AWS Budget and how much of it is used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetStatus {
    name: String,
    limit: Usd,
    actual: Usd,
    forecast: Option<Usd>,
}

impl BudgetStatus {
    /// Builds a budget status.
    ///
    /// # Errors
    ///
    /// Returns [`ReportError::Empty`] if `name` is empty.
    pub fn new(name: &str, limit: Usd, actual: Usd, forecast: Option<Usd>) -> Result<Self, ReportError> {
        if name.trim().is_empty() {
            return Err(ReportError::Empty("budget name"));
        }
        Ok(Self { name: name.to_owned(), limit, actual, forecast })
    }

    /// Budget name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Budget limit.
    #[must_use]
    pub const fn limit(&self) -> Usd {
        self.limit
    }

    /// Actual spend in the budget period.
    #[must_use]
    pub const fn actual(&self) -> Usd {
        self.actual
    }

    /// Forecast spend for the period, if AWS has one.
    #[must_use]
    pub const fn forecast(&self) -> Option<Usd> {
        self.forecast
    }

    /// Used share of the limit, in tenths of a percent. `None` for a zero limit.
    #[must_use]
    pub fn used_permille(&self) -> Option<i64> {
        Usd::share_permille(self.actual, self.limit)
    }

    /// True if actual spend is above the limit.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.actual > self.limit
    }
}

/// Current-month and last-month cost for one account, by service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostSummary {
    account: AccountId,
    month: Month,
    current_total: Usd,
    last_total: Usd,
    services: Vec<ServiceCost>,
}

impl CostSummary {
    /// Builds a summary from per-service costs.
    ///
    /// Services are sorted by current cost, highest first, then by name. Totals are the sums.
    ///
    /// # Errors
    ///
    /// Returns [`ReportError::Money`] if a total overflows, or [`ReportError::Empty`]
    /// for an empty service name.
    pub fn new(
        account: AccountId,
        month: Month,
        current: &BTreeMap<String, Usd>,
        last: &BTreeMap<String, Usd>,
    ) -> Result<Self, ReportError> {
        let names: BTreeSet<&String> = current.keys().chain(last.keys()).collect();
        let mut services = Vec::with_capacity(names.len());
        for name in names {
            if name.trim().is_empty() {
                return Err(ReportError::Empty("service name"));
            }
            services.push(ServiceCost {
                service: name.clone(),
                current: current.get(name).copied().unwrap_or(Usd::ZERO),
                last: last.get(name).copied().unwrap_or(Usd::ZERO),
            });
        }
        services.sort_by(|a, b| b.current.cmp(&a.current).then_with(|| a.service.cmp(&b.service)));
        Ok(Self {
            account,
            month,
            current_total: Usd::sum(current.values().copied())?,
            last_total: Usd::sum(last.values().copied())?,
            services,
        })
    }

    /// Account the costs belong to.
    #[must_use]
    pub const fn account(&self) -> &AccountId {
        &self.account
    }

    /// The current month.
    #[must_use]
    pub const fn month(&self) -> Month {
        self.month
    }

    /// Total cost so far this month.
    #[must_use]
    pub const fn current_total(&self) -> Usd {
        self.current_total
    }

    /// Total cost for all of last month.
    #[must_use]
    pub const fn last_total(&self) -> Usd {
        self.last_total
    }

    /// Per-service costs, highest current cost first.
    #[must_use]
    pub fn services(&self) -> &[ServiceCost] {
        &self.services
    }
}

/// Total cost for one month.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonthCost {
    month: Month,
    amount: Usd,
}

impl MonthCost {
    /// The month.
    #[must_use]
    pub const fn month(self) -> Month {
        self.month
    }

    /// Total cost in the month.
    #[must_use]
    pub const fn amount(self) -> Usd {
        self.amount
    }
}

/// Monthly totals, oldest first, one entry per month.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostTrend {
    points: Vec<MonthCost>,
}

impl CostTrend {
    /// Builds a trend. The map keeps months unique and in order.
    #[must_use]
    pub fn new(totals: &BTreeMap<Month, Usd>) -> Self {
        Self {
            points: totals.iter().map(|(&month, &amount)| MonthCost { month, amount }).collect(),
        }
    }

    /// Monthly totals, oldest first.
    #[must_use]
    pub fn points(&self) -> &[MonthCost] {
        &self.points
    }

    /// Highest monthly total, or zero for an empty trend.
    #[must_use]
    pub fn peak(&self) -> Usd {
        self.points.iter().map(|p| p.amount).max().unwrap_or(Usd::ZERO)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usd(dollars: i64) -> Usd {
        Usd::from_micros(dollars * 1_000_000)
    }

    #[test]
    fn summary_sorts_and_sums() {
        let account = AccountId::new("123456789012");
        let month = Month::new(2026, 12);
        let (Ok(account), Ok(month)) = (account, month) else {
            panic!("fixture ids are valid");
        };
        let current = BTreeMap::from([("S3".to_owned(), usd(5)), ("EC2".to_owned(), usd(20))]);
        let last = BTreeMap::from([("EC2".to_owned(), usd(30)), ("Lambda".to_owned(), usd(1))]);
        let summary = CostSummary::new(account, month, &current, &last);
        let Ok(summary) = summary else { panic!("summary builds") };

        assert_eq!(summary.current_total(), usd(25));
        assert_eq!(summary.last_total(), usd(31));
        let order: Vec<&str> = summary.services().iter().map(ServiceCost::service).collect();
        assert_eq!(order, ["EC2", "S3", "Lambda"]);
    }

    #[test]
    fn budget_usage() {
        let Ok(budget) = BudgetStatus::new("monthly", usd(100), usd(120), None) else {
            panic!("budget builds")
        };
        assert!(budget.is_over());
        assert_eq!(budget.used_permille(), Some(1200));
        assert!(BudgetStatus::new(" ", usd(1), usd(1), None).is_err());
    }
}
