//! Live checks against a real AWS profile. Ignored by default.
//!
//! Run with: `HAWKINS_TEST_PROFILE=my-profile cargo test -p hawkins-aws --test live -- --ignored --nocapture`

use hawkins_aws::{FetchError, Session, fetch_audit, fetch_dashboard, fetch_explore, fetch_tag_keys, fetch_trend};
use hawkins_core::{
    AuditConfig, AuditRule, CostMetric, Date, DateRange, Dimension, ExploreQuery, GroupBy, ProfileName, Step,
};

fn profile() -> Option<ProfileName> {
    let name = std::env::var("HAWKINS_TEST_PROFILE").ok()?;
    ProfileName::new(&name).ok()
}

fn report(e: &FetchError) {
    println!("error (retryable={}): {e}", e.is_retryable());
    if let Some(hint) = e.hint() {
        println!("hint: {hint}");
    }
}

// Not #[tokio::test]: its expansion carries allow(clippy::expect_used), which the forbid lint rejects.
#[test]
#[ignore = "needs HAWKINS_TEST_PROFILE and live AWS credentials"]
fn live_profile_round_trip() {
    match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime.block_on(round_trip()),
        Err(e) => panic!("tokio runtime failed to start: {e}"),
    }
}

async fn round_trip() {
    let Some(profile) = profile() else {
        println!("HAWKINS_TEST_PROFILE not set; skipping");
        return;
    };
    let session = match Session::connect(profile).await {
        Ok(s) => s,
        Err(e) => {
            report(&e);
            return;
        }
    };
    println!("account {}", session.account());
    let Ok(today) = Date::today_utc() else { return };
    match fetch_dashboard(&session, today).await {
        Ok(d) => {
            println!("this month {} last month {}", d.summary.current_total(), d.summary.last_total());
            for s in d.summary.services().iter().take(5) {
                println!("  {} {}", s.service(), s.current());
            }
            match d.budgets {
                Ok(b) => println!("{} budgets", b.len()),
                Err(e) => report(&e),
            }
        }
        Err(e) => report(&e),
    }
    match fetch_trend(&session, today, 6).await {
        Ok(t) => t.points().iter().for_each(|p| println!("  {} {}", p.month(), p.amount())),
        Err(e) => report(&e),
    }
    let Ok(range) = DateRange::last_days(14, today) else { return };
    let Ok(group) = GroupBy::dimension(Dimension::Region) else { return };
    let Ok(query) = ExploreQuery::new(range, Step::Daily, CostMetric::Amortized, group, Vec::new()) else { return };
    match fetch_explore(&session, &query).await {
        Ok(r) => {
            println!("explore: {} periods, {} groups, total {}", r.periods().len(), r.groups().len(), r.total());
            for g in r.groups().iter().take(5) {
                println!("  {} {}", g.key(), g.total());
            }
        }
        Err(e) => report(&e),
    }
    match fetch_tag_keys(&session, range).await {
        Ok(keys) => println!("{} cost allocation tag keys", keys.len()),
        Err(e) => report(&e),
    }
    let rules: Result<Vec<AuditRule>, _> = hawkins_core::example_rules().iter().map(AuditRule::new).collect();
    let Some(config) = rules.ok().and_then(|r| AuditConfig::new(r).ok()) else {
        println!("example rules invalid");
        return;
    };
    match fetch_audit(&session, today, &config, &hawkins_core::AuditRegions::ProfileDefault).await {
        Ok(a) => {
            println!("{} findings, {} resources checked, {} scan errors", a.findings().len(), a.resources_checked(), a.errors().len());
            println!("{} regions refused access", a.refused_regions().len());
            for (rule, count) in a.count_by_rule() {
                println!("  {rule}: {count}");
            }
            for e in a.errors().iter().take(10) {
                println!("  error: {e}");
            }
        }
        Err(e) => report(&e),
    }
}
