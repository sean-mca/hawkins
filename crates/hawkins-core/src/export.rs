//! CSV text for cost, trend, explore, and audit reports.
//!
//! Output follows RFC 4180: comma separated, `\r\n` line ends, and a cell is quoted when it
//! holds a comma, quote, or line break. Text that comes from AWS (service names, Name tags,
//! snapshot descriptions) may start with `=`, `+`, `-`, or `@`; such cells get a leading `'`
//! so a spreadsheet shows them as text instead of running them as a formula.
//! Money cells are plain dollars with two decimals, such as `1234.56`.

use crate::audit::AuditReport;
use crate::explore::{ExploreQuery, ExploreResult};
use crate::ids::{AccountId, ProfileName};
use thiserror::Error;

use crate::money::Usd;
use crate::report::{BudgetStatus, CostSummary, CostTrend};

/// One CSV row being built.
struct Row<'a> {
    out: &'a mut String,
    first: bool,
}

impl Row<'_> {
    /// Adds a text cell, guarded against spreadsheet formulas.
    fn text(&mut self, value: &str) -> &mut Self {
        let starts_formula = value.starts_with(['=', '+', '-', '@', '\t', '\r']);
        if starts_formula {
            self.raw(&format!("'{value}"))
        } else {
            self.raw(value)
        }
    }

    /// Adds a cell as is, quoting only when needed. For numbers and fixed labels.
    fn raw(&mut self, value: &str) -> &mut Self {
        if !self.first {
            self.out.push(',');
        }
        self.first = false;
        if value.contains([',', '"', '\n', '\r']) {
            self.out.push('"');
            self.out.push_str(&value.replace('"', "\"\""));
            self.out.push('"');
        } else {
            self.out.push_str(value);
        }
        self
    }
}

impl Drop for Row<'_> {
    fn drop(&mut self) {
        self.out.push_str("\r\n");
    }
}

fn row(out: &mut String) -> Row<'_> {
    Row { out, first: true }
}

fn header(out: &mut String, names: &[&str]) {
    let mut r = row(out);
    for name in names {
        r.raw(name);
    }
}

/// Cost by service, then budgets, in one table.
///
/// `row_type` is `service` or `budget`. A service row has this month and last month. A
/// budget row has its spend so far in `this_month_usd`, plus its limit and forecast (empty
/// when AWS has none). Budget periods follow each budget's own setting in AWS.
#[must_use]
pub fn cost_csv(profile: &ProfileName, summary: &CostSummary, budgets: &[BudgetStatus]) -> String {
    let mut out = String::new();
    header(
        &mut out,
        &[
            "profile",
            "account",
            "month",
            "row_type",
            "name",
            "this_month_usd",
            "last_month_usd",
            "budget_limit_usd",
            "budget_forecast_usd",
        ],
    );
    let month = summary.month().to_string();
    for service in summary.services() {
        row(&mut out)
            .text(profile.as_str())
            .raw(summary.account().as_str())
            .raw(&month)
            .raw("service")
            .text(service.service())
            .raw(&service.current().to_plain_string())
            .raw(&service.last().to_plain_string())
            .raw("")
            .raw("");
    }
    for budget in budgets {
        row(&mut out)
            .text(profile.as_str())
            .raw(summary.account().as_str())
            .raw(&month)
            .raw("budget")
            .text(budget.name())
            .raw(&budget.actual().to_plain_string())
            .raw("")
            .raw(&budget.limit().to_plain_string())
            .raw(&budget.forecast().map(Usd::to_plain_string).unwrap_or_default());
    }
    out
}

/// Why CSV files could not be joined.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum CombineError {
    /// There was nothing to join.
    #[error("no CSV to join")]
    Empty,
    /// A file has different columns than the first one.
    #[error("CSV file {index} has different columns than the first file")]
    HeaderMismatch {
        /// Position of the file, from 1.
        index: usize,
    },
}

/// Joins CSV texts built by this module for different profiles into one file.
///
/// The first header is kept; every other file must have the same header, which is dropped.
/// Every row already names its profile and account, so the result is one clean table.
///
/// # Errors
///
/// Returns [`CombineError::Empty`] for no input and [`CombineError::HeaderMismatch`] when
/// the files are not the same kind.
pub fn combine_csv<'a>(parts: impl IntoIterator<Item = &'a str>) -> Result<String, CombineError> {
    let mut out = String::new();
    let mut first_header: Option<&str> = None;
    for (index, part) in parts.into_iter().enumerate() {
        let (head, rows) = part.split_once("\r\n").unwrap_or((part, ""));
        match first_header {
            None => {
                first_header = Some(head);
                out.push_str(head);
                out.push_str("\r\n");
            }
            Some(expected) if expected != head => return Err(CombineError::HeaderMismatch { index: index + 1 }),
            Some(_) => {}
        }
        out.push_str(rows);
    }
    if first_header.is_none() {
        return Err(CombineError::Empty);
    }
    Ok(out)
}

/// Monthly totals, oldest first. The last month is month to date.
#[must_use]
pub fn trend_csv(profile: &ProfileName, account: &AccountId, trend: &CostTrend) -> String {
    let mut out = String::new();
    header(&mut out, &["profile", "account", "month", "cost_usd"]);
    for point in trend.points() {
        row(&mut out)
            .text(profile.as_str())
            .raw(account.as_str())
            .raw(&point.month().to_string())
            .raw(&point.amount().to_plain_string());
    }
    out
}

/// Audit findings, one row each, in report order.
#[must_use]
pub fn audit_csv(profile: &ProfileName, account: &AccountId, report: &AuditReport) -> String {
    let mut out = String::new();
    header(&mut out, &["profile", "account", "rule_id", "rule", "resource_type", "region", "resource_id", "detail"]);
    for finding in report.findings() {
        row(&mut out)
            .text(profile.as_str())
            .raw(account.as_str())
            .raw(finding.rule().as_str())
            .text(finding.rule_name())
            .raw(finding.resource_type().as_str())
            .raw(finding.region().as_str())
            .text(finding.resource_id())
            .text(finding.detail());
    }
    out
}

/// Explore results in long form: one row per group per period, so any spreadsheet can pivot it.
///
/// The `group_by` and `metric` columns repeat the query, so a saved file explains itself.
#[must_use]
pub fn explore_csv(profile: &ProfileName, account: &AccountId, query: &ExploreQuery, result: &ExploreResult) -> String {
    let mut out = String::new();
    header(&mut out, &["profile", "account", "period_start", "group_by", "group", "metric", "cost_usd"]);
    let group_by = query.group_by().to_string();
    for group in result.groups() {
        for (period, amount) in result.periods().iter().zip(group.amounts()) {
            row(&mut out)
                .text(profile.as_str())
                .raw(account.as_str())
                .raw(&period.to_string())
                .text(&group_by)
                .text(group.key())
                .raw(query.metric().api_name())
                .raw(&amount.to_plain_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use crate::calendar::Month;
    use crate::ids::Region;
    use crate::audit::{AuditRule, Finding, RuleDraft};
    use crate::calendar::Date;
    use crate::explore::{CostMetric, DateRange, GroupBy, Step};

    fn ids() -> (ProfileName, AccountId) {
        let (Ok(p), Ok(a)) = (ProfileName::new("dev"), AccountId::new("123456789012")) else {
            panic!("fixture ids are valid");
        };
        (p, a)
    }

    #[test]
    fn cost_rows_quote_commas_and_keep_order() {
        let (profile, account) = ids();
        let Ok(month) = Month::new(2026, 12) else { panic!("month valid") };
        let current = BTreeMap::from([
            ("EC2 - Other".to_owned(), Usd::from_micros(2_000_000)),
            ("Tax, sales".to_owned(), Usd::from_micros(10_000_000)),
        ]);
        let Ok(summary) = CostSummary::new(account, month, &current, &BTreeMap::new()) else {
            panic!("summary builds")
        };
        let Ok(budget) = BudgetStatus::new("=team", Usd::from_micros(50_000_000), Usd::from_micros(12_000_000), None)
        else {
            panic!("budget builds")
        };
        let csv = cost_csv(&profile, &summary, &[budget]);
        assert_eq!(
            csv,
            "profile,account,month,row_type,name,this_month_usd,last_month_usd,budget_limit_usd,budget_forecast_usd\r\n\
             dev,123456789012,2026-12,service,\"Tax, sales\",10.00,0.00,,\r\n\
             dev,123456789012,2026-12,service,EC2 - Other,2.00,0.00,,\r\n\
             dev,123456789012,2026-12,budget,'=team,12.00,,50.00,\r\n"
        );
    }

    #[test]
    fn combine_keeps_one_header_and_rejects_other_kinds() {
        let a = "h1,h2\r\na,1\r\n";
        let b = "h1,h2\r\nb,2\r\n";
        assert_eq!(combine_csv([a, b]), Ok("h1,h2\r\na,1\r\nb,2\r\n".to_owned()));
        assert_eq!(combine_csv([a, "x\r\n"]), Err(CombineError::HeaderMismatch { index: 2 }));
        assert_eq!(combine_csv([]), Err(CombineError::Empty));
        assert_eq!(combine_csv(["h1,h2\r\n", b]), Ok("h1,h2\r\nb,2\r\n".to_owned()));
    }

    #[test]
    fn audit_guards_formulas_and_escapes_quotes() {
        let (profile, account) = ids();
        let draft = RuleDraft {
            id: "gp2".to_owned(),
            name: "=gp2, volumes".to_owned(),
            enabled: true,
            resource_type: "AWS::EC2::Volume".to_owned(),
            match_mode: "all".to_owned(),
            ..RuleDraft::default()
        };
        let Ok(rule) = AuditRule::new(&draft) else { panic!("rule valid") };
        let Ok(region) = Region::new("eu-west-1") else { panic!("region valid") };
        let finding = Finding::new(&rule, region, "vol-1", "Size=8, Name=HYPERLINK(\"x\")", &serde_json::Value::Null);
        let Ok(finding) = finding else { panic!("finding valid") };
        let report = AuditReport::new(vec![finding], BTreeSet::new(), 1, Vec::new(), BTreeSet::new());
        let csv = audit_csv(&profile, &account, &report);
        let Some(line) = csv.lines().nth(1) else { panic!("one data row") };
        assert_eq!(
            line,
            "dev,123456789012,gp2,\"'=gp2, volumes\",AWS::EC2::Volume,eu-west-1,vol-1,\"Size=8, Name=HYPERLINK(\"\"x\"\")\""
        );

        let Ok(region) = Region::new("eu-west-1") else { panic!("region valid") };
        let Ok(bad) = Finding::new(&rule, region, "vol-2", "=cmd|' /C calc'!A0", &serde_json::Value::Null) else { panic!("finding valid") };
        let report = AuditReport::new(vec![bad], BTreeSet::new(), 1, Vec::new(), BTreeSet::new());
        let csv = audit_csv(&profile, &account, &report);
        assert!(csv.contains(",'=cmd|' /C calc'!A0\r\n"), "{csv}");
    }

    #[test]
    fn trend_rows_use_iso_months() {
        let (profile, account) = ids();
        let (Ok(nov), Ok(dec)) = (Month::new(2026, 11), Month::new(2026, 12)) else { panic!("months valid") };
        let trend = CostTrend::new(&BTreeMap::from([
            (dec, Usd::from_micros(1_500_000)),
            (nov, Usd::from_micros(-10_000)),
        ]));
        assert_eq!(
            trend_csv(&profile, &account, &trend),
            "profile,account,month,cost_usd\r\ndev,123456789012,2026-11,-0.01\r\ndev,123456789012,2026-12,1.50\r\n"
        );
    }

    #[test]
    fn explore_rows_are_long_form_and_guard_formulas() {
        let (profile, account) = ids();
        let (Ok(d1), Ok(d2)) = (Date::new(2026, 12, 1), Date::new(2026, 12, 2)) else { panic!("dates valid") };
        let Ok(range) = DateRange::new(d1, d2, d2) else { panic!("range valid") };
        let Ok(tag) = crate::explore::TagKey::new("team") else { panic!("key valid") };
        let Ok(query) = ExploreQuery::new(range, Step::Daily, CostMetric::Amortized, GroupBy::Tag(tag), Vec::new())
        else {
            panic!("query valid")
        };
        let costs = BTreeMap::from([("=evil".to_owned(), BTreeMap::from([(d2, Usd::from_micros(3_000_000))]))]);
        let Ok(result) = ExploreResult::new(&BTreeSet::from([d1, d2]), &costs) else { panic!("result builds") };
        assert_eq!(
            explore_csv(&profile, &account, &query, &result),
            "profile,account,period_start,group_by,group,metric,cost_usd\r\n\
             dev,123456789012,2026-12-01,Tag: team,'=evil,AmortizedCost,0.00\r\n\
             dev,123456789012,2026-12-02,Tag: team,'=evil,AmortizedCost,3.00\r\n"
        );
    }
}
