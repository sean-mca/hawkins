//! Runs the user's audit rules through the AWS Cloud Control API.
//!
//! Cloud Control lists any CloudFormation resource type with one call shape, so Hawkins needs
//! no code per service. Rules that look at the same type in the same way share one scan per
//! region, so each resource is listed and read once. Scans run as their own tasks, a few at a
//! time. A failing scan, or a resource that cannot be read, is kept in [`AuditReport::errors`]
//! and the rest still count.
//!
//! Every call here only reads. Cloud Control and the CloudFormation registry are free to call;
//! AWS may still bill the reads it makes on the services behind them as normal API use.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aws_config::SdkConfig;
use aws_config::retry::RetryConfig;
use aws_sdk_cloudcontrol::Client as CloudControl;
use aws_sdk_cloudformation::types::{Category, DeprecatedStatus, ProvisioningType, RegistryType, TypeFilters, Visibility};
use hawkins_core::{
    AuditConfig, AuditRegions, AuditReport, AuditRule, Date, Finding, MAX_SAMPLE, ProfileName, Region, RegionScope, ResourceSchema,
    ResourceType, RuleId, Sample, SampleResource, ScanError,
};
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::error::{FetchError, classify};
use crate::session::Session;

const OP_REGIONS: &str = "ec2:DescribeRegions";
const OP_LIST: &str = "cloudcontrol:ListResources";
const OP_GET: &str = "cloudcontrol:GetResource";
const OP_TYPES: &str = "cloudformation:ListTypes";
const OP_DESCRIBE: &str = "cloudformation:DescribeType";
/// Scans run at the same time. Cloud Control throttles bursts.
const MAX_PARALLEL: usize = 8;
/// Attempts per Cloud Control call, including the first. Reads are throttled often, so this
/// is higher than for other calls, and the client slows down when AWS pushes back.
const CLOUD_CONTROL_ATTEMPTS: u32 = 8;
/// A scan stops after this many reads fail in a row: it is most likely a missing permission,
/// and the rest would fail the same way.
const MAX_FAILED_READS_IN_A_ROW: u32 = 5;
/// Full reads at the same time while sampling.
const SAMPLE_PARALLEL: usize = 5;
/// Most resources one scan reads, so a broad rule cannot run for hours.
pub const MAX_RESOURCES_PER_SCAN: usize = 10_000;

/// Rules that share one scan: the same type, region, list filter, and read mode.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ScanKey {
    resource_type: ResourceType,
    region: Region,
    list_filter: Option<String>,
    full_details: bool,
}

/// Groups enabled rules into scans. `default_regions` is used for rules with no regions of
/// their own.
fn plan_scans(rules: &[AuditRule], default_regions: &BTreeSet<Region>) -> BTreeMap<ScanKey, Vec<AuditRule>> {
    let mut scans: BTreeMap<ScanKey, Vec<AuditRule>> = BTreeMap::new();
    for rule in rules {
        let regions: Vec<Region> = match rule.regions() {
            RegionScope::Only(set) => set.iter().cloned().collect(),
            // `RegionScope` may grow; anything else means the default regions.
            _ => default_regions.iter().cloned().collect(),
        };
        for region in regions {
            let key = ScanKey {
                resource_type: rule.resource_type().clone(),
                region,
                list_filter: rule.list_filter().map(str::to_owned),
                full_details: rule.full_details(),
            };
            scans.entry(key).or_default().push(rule.clone());
        }
    }
    scans
}

/// Runs every enabled rule in `config`, each in its regions.
///
/// Rules with no regions of their own look in `default_regions`: the profile's region,
/// every region enabled for the account, or a chosen list.
///
/// A region where AWS denies every scan (an organization often blocks unused regions) is
/// listed in [`AuditReport::refused_regions`], not as errors. If every region is denied,
/// it is most likely a missing permission, so those stay errors.
///
/// # Errors
///
/// Returns a [`FetchError`] only if the region list is needed and cannot be read. Any other
/// failure is kept in [`AuditReport::errors`].
pub async fn fetch_audit(
    session: &Session,
    today: Date,
    config: &AuditConfig,
    default_regions: &AuditRegions,
) -> Result<AuditReport, FetchError> {
    let rules: Vec<AuditRule> = config.enabled().cloned().collect();
    let needs_default = rules.iter().any(|r| !matches!(r.regions(), RegionScope::Only(_)));
    let defaults = if needs_default { resolve_regions(session, default_regions).await? } else { BTreeSet::new() };

    let limit = Arc::new(Semaphore::new(MAX_PARALLEL));
    let mut tasks = JoinSet::new();
    for (key, group) in plan_scans(&rules, &defaults) {
        let sdk = session.in_region(&key.region);
        let profile = session.profile().clone();
        let limit = Arc::clone(&limit);
        tasks.spawn(async move {
            // The semaphore is never closed, so acquiring only waits.
            let _permit = limit.acquire_owned().await;
            let out = scan(&profile, &key, &group, &sdk, today).await;
            (key.region, group, out)
        });
    }

    let mut findings = Vec::new();
    let mut errors = Vec::new();
    let mut checked: u64 = 0;
    let mut by_region: BTreeMap<Region, RegionTally> = BTreeMap::new();
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok((region, group, out)) => {
                checked = checked.saturating_add(out.checked);
                findings.extend(out.findings);
                let tally = by_region.entry(region.clone()).or_default();
                tally.scans = tally.scans.saturating_add(1);
                for problem in &out.problems {
                    for rule in &group {
                        errors.push(ScanError::new(Some(rule.id().clone()), Some(region.clone()), problem));
                    }
                }
                if let Some(denied) = out.denied {
                    for rule in &group {
                        tally.denied.push(ScanError::new(Some(rule.id().clone()), Some(region.clone()), &denied));
                    }
                    tally.denied_scans = tally.denied_scans.saturating_add(1);
                }
            }
            Err(join) => errors.push(ScanError::new(None, None, &format!("scan task stopped: {join}"))),
        }
    }
    let (refused, denied_errors) = split_refused(by_region);
    errors.extend(denied_errors);
    let ran: BTreeSet<RuleId> = rules.iter().map(|r| r.id().clone()).collect();
    Ok(AuditReport::new(findings, ran, checked, errors, refused))
}

/// Scans in one region, and the ones AWS denied.
#[derive(Debug, Default)]
struct RegionTally {
    scans: u32,
    denied_scans: u32,
    denied: Vec<ScanError>,
}

impl RegionTally {
    const fn all_denied(&self) -> bool {
        self.scans > 0 && self.denied_scans == self.scans
    }
}

/// Regions where every scan was denied, and the denials that stay errors. If no region
/// worked, nothing counts as a refused region: that is a permission problem.
fn split_refused(by_region: BTreeMap<Region, RegionTally>) -> (BTreeSet<Region>, Vec<ScanError>) {
    let some_region_worked = by_region.values().any(|t| !t.all_denied());
    let mut refused = BTreeSet::new();
    let mut errors = Vec::new();
    for (region, tally) in by_region {
        if some_region_worked && tally.all_denied() {
            refused.insert(region);
        } else {
            errors.extend(tally.denied);
        }
    }
    (refused, errors)
}

/// The regions for rules with no regions of their own.
async fn resolve_regions(session: &Session, choice: &AuditRegions) -> Result<BTreeSet<Region>, FetchError> {
    match choice {
        AuditRegions::Chosen(set) => Ok(set.clone()),
        AuditRegions::AllEnabled => enabled_regions(session).await,
        // `AuditRegions` may grow; anything else means the profile's region.
        _ => Ok(BTreeSet::from([session.default_region().clone()])),
    }
}

/// Regions enabled for the account.
async fn enabled_regions(session: &Session) -> Result<BTreeSet<Region>, FetchError> {
    let out = aws_sdk_ec2::Client::new(session.home_config())
        .describe_regions()
        .send()
        .await
        .map_err(|e| classify(session.profile(), OP_REGIONS, &e))?;
    Ok(out.regions().iter().filter_map(|r| r.region_name()).filter_map(|n| Region::new(n).ok()).collect())
}

/// What one scan found.
#[derive(Debug, Default)]
struct ScanOut {
    findings: Vec<Finding>,
    checked: u64,
    /// What went wrong, as text for the user. The scan keeps what it found before.
    problems: Vec<String>,
    /// Set when AWS denied the first list call. Kept apart from `problems` so a region
    /// that denies everything can be reported once.
    denied: Option<String>,
}

/// Reads that failed in one scan.
#[derive(Debug, Default)]
struct FailedReads {
    count: u64,
    in_a_row: u32,
    /// The first failure, as `resource: error`.
    first: Option<String>,
}

impl FailedReads {
    fn record(&mut self, id: &str, error: &FetchError) {
        self.count = self.count.saturating_add(1);
        self.in_a_row = self.in_a_row.saturating_add(1);
        if self.first.is_none() {
            self.first = Some(failure_text(id, error));
        }
    }

    const fn should_stop(&self) -> bool {
        self.in_a_row >= MAX_FAILED_READS_IN_A_ROW
    }

    fn summary(&self, read: u64) -> Option<String> {
        let first = self.first.as_ref()?;
        let total = read.saturating_add(self.count);
        Some(format!("could not read {} of {total} resources. First: {first}", self.count))
    }
}

/// `resource: error`, with a next step when there is one.
fn failure_text(id: &str, error: &FetchError) -> String {
    match error.hint() {
        Some(hint) => format!("{id}: {error} ({hint})"),
        None => format!("{id}: {error}"),
    }
}

/// A Cloud Control client that retries throttled calls more than the default.
fn cloud_control(sdk: &SdkConfig) -> CloudControl {
    let config = aws_sdk_cloudcontrol::config::Builder::from(sdk)
        .retry_config(RetryConfig::adaptive().with_max_attempts(CLOUD_CONTROL_ATTEMPTS))
        .build();
    CloudControl::from_conf(config)
}

async fn scan(profile: &ProfileName, key: &ScanKey, rules: &[AuditRule], sdk: &SdkConfig, today: Date) -> ScanOut {
    let client = cloud_control(sdk);
    let mut pages = client
        .list_resources()
        .type_name(key.resource_type.as_str())
        .set_resource_model(key.list_filter.clone())
        .into_paginator()
        .send();
    let mut out = ScanOut::default();
    let mut failed = FailedReads::default();
    let mut seen: usize = 0;
    'pages: while let Some(page) = pages.next().await {
        let page = match page {
            Ok(page) => page,
            Err(e) => {
                let e = classify(profile, OP_LIST, &e);
                if seen == 0 && e.is_access_denied() {
                    out.denied = Some(failure_text(key.resource_type.as_str(), &e));
                } else {
                    // Keep what earlier pages found.
                    out.problems.push(e.to_string());
                }
                break;
            }
        };
        for resource in page.resource_descriptions() {
            if seen >= MAX_RESOURCES_PER_SCAN {
                out.problems.push(format!(
                    "stopped after {MAX_RESOURCES_PER_SCAN} resources; narrow the rule's regions or filter"
                ));
                break 'pages;
            }
            let Some(id) = resource.identifier().filter(|i| !i.is_empty()) else { continue };
            seen += 1;
            let props = if key.full_details {
                match read_full(&client, profile, &key.resource_type, id).await {
                    Ok(Some(props)) => props,
                    // Deleted between the list and the read.
                    Ok(None) => continue,
                    Err(e) => {
                        failed.record(id, &e);
                        if failed.should_stop() {
                            out.problems.push(format!(
                                "stopped after {MAX_FAILED_READS_IN_A_ROW} reads in a row failed. Last: {}",
                                failure_text(id, &e)
                            ));
                            break 'pages;
                        }
                        continue;
                    }
                }
            } else {
                match parse_props(profile, OP_LIST, resource.properties()) {
                    Ok(props) => props,
                    Err(e) => {
                        failed.record(id, &e);
                        continue;
                    }
                }
            };
            failed.in_a_row = 0;
            out.checked = out.checked.saturating_add(1);
            for rule in rules {
                if rule.matches(&props, today) {
                    // Only an empty ID fails, and empty IDs were skipped above.
                    if let Ok(finding) = Finding::new(rule, key.region.clone(), id, &rule.describe(&props), &props) {
                        out.findings.push(finding);
                    }
                }
            }
        }
    }
    // A stop message already names the failures in a row; add the summary only for others.
    let only_the_stop = failed.should_stop() && failed.count <= u64::from(failed.in_a_row);
    if let Some(summary) = failed.summary(out.checked).filter(|_| !only_the_stop) {
        out.problems.push(summary);
    }
    out
}

/// Reads one resource in full. `None` if it no longer exists.
async fn read_full(
    client: &CloudControl,
    profile: &ProfileName,
    resource_type: &ResourceType,
    id: &str,
) -> Result<Option<Value>, FetchError> {
    let result = client.get_resource().type_name(resource_type.as_str()).identifier(id).send().await;
    match result {
        Ok(out) => parse_props(profile, OP_GET, out.resource_description().and_then(|d| d.properties())).map(Some),
        Err(e) => {
            let e = classify(profile, OP_GET, &e);
            if matches!(&e, FetchError::Refused { code: Some(code), .. } if code == "ResourceNotFoundException") {
                Ok(None)
            } else {
                Err(e)
            }
        }
    }
}

/// Parses the properties JSON Cloud Control returns. None means an empty object.
fn parse_props(profile: &ProfileName, op: &'static str, text: Option<&str>) -> Result<Value, FetchError> {
    match text {
        None => Ok(Value::Object(serde_json::Map::new())),
        Some(text) => serde_json::from_str(text).map_err(|e| FetchError::bad_data(profile, op, format!("properties: {e}"))),
    }
}

/// Reads up to [`MAX_SAMPLE`] resources of one type, for the rule builder: one list call, then
/// a full read of each, a few at a time. `region` `None` means the profile's region. A full
/// read that fails keeps the listed properties and is counted in [`Sample::failed_reads`].
///
/// # Errors
///
/// Returns a [`FetchError`] if the list call fails.
pub async fn fetch_samples(
    session: &Session,
    resource_type: &ResourceType,
    region: Option<&Region>,
    list_filter: Option<&str>,
) -> Result<Sample, FetchError> {
    let profile = session.profile().clone();
    let region = region.cloned().unwrap_or_else(|| session.default_region().clone());
    let client = cloud_control(&session.in_region(&region));
    let max = i32::try_from(MAX_SAMPLE).unwrap_or(i32::MAX);
    let page = client
        .list_resources()
        .type_name(resource_type.as_str())
        .set_resource_model(list_filter.map(str::to_owned))
        .max_results(max)
        .send()
        .await
        .map_err(|e| classify(&profile, OP_LIST, &e))?;
    let more = page.next_token().is_some_and(|t| !t.is_empty());

    let mut listed: Vec<(String, Value)> = Vec::new();
    for resource in page.resource_descriptions().iter().take(MAX_SAMPLE) {
        let Some(id) = resource.identifier().filter(|i| !i.is_empty()) else { continue };
        let props = parse_props(&profile, OP_LIST, resource.properties()).unwrap_or(Value::Object(serde_json::Map::new()));
        listed.push((id.to_owned(), props));
    }

    let limit = Arc::new(Semaphore::new(SAMPLE_PARALLEL));
    let mut reads = JoinSet::new();
    for (index, (id, _)) in listed.iter().enumerate() {
        let (client, profile, kind, id, limit) =
            (client.clone(), profile.clone(), resource_type.clone(), id.clone(), Arc::clone(&limit));
        reads.spawn(async move {
            // The semaphore is never closed, so acquiring only waits.
            let _permit = limit.acquire_owned().await;
            (index, read_full(&client, &profile, &kind, &id).await)
        });
    }
    let mut full: BTreeMap<usize, Value> = BTreeMap::new();
    let mut failed: usize = 0;
    let mut gone: BTreeSet<usize> = BTreeSet::new();
    while let Some(joined) = reads.join_next().await {
        match joined {
            Ok((index, Ok(Some(props)))) => {
                full.insert(index, props);
            }
            // Deleted between the list and the read.
            Ok((index, Ok(None))) => {
                gone.insert(index);
            }
            Ok((_, Err(_))) | Err(_) => failed = failed.saturating_add(1),
        }
    }
    let resources: Vec<SampleResource> = listed
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !gone.contains(index))
        .filter_map(|(index, (id, props))| SampleResource::new(&id, props, full.remove(&index)).ok())
        .collect();
    Ok(Sample::new(resource_type.clone(), region, resources, more, failed))
}

/// Every AWS resource type that Cloud Control can work with, by name. For the rule editor.
///
/// # Errors
///
/// Returns a [`FetchError`] if the registry cannot be read.
pub async fn fetch_resource_types(session: &Session) -> Result<Vec<ResourceType>, FetchError> {
    let profile = session.profile();
    let client = aws_sdk_cloudformation::Client::new(session.home_config());
    let mut names = BTreeSet::new();
    // Cloud Control supports both kinds; non-provisionable types cannot be listed.
    for kind in [ProvisioningType::FullyMutable, ProvisioningType::Immutable] {
        let mut pages = client
            .list_types()
            .visibility(Visibility::Public)
            .r#type(RegistryType::Resource)
            .provisioning_type(kind)
            .deprecated_status(DeprecatedStatus::Live)
            .filters(TypeFilters::builder().category(Category::AwsTypes).build())
            .into_paginator()
            .send();
        while let Some(page) = pages.next().await {
            let page = page.map_err(|e| classify(profile, OP_TYPES, &e))?;
            names.extend(page.type_summaries().iter().filter_map(|t| t.type_name()).filter_map(|n| ResourceType::new(n).ok()));
        }
    }
    Ok(names.into_iter().collect())
}

/// The schema of one resource type: its properties and whether it can be listed.
///
/// # Errors
///
/// Returns a [`FetchError`] if the type is unknown or its schema cannot be read.
pub async fn fetch_resource_schema(session: &Session, resource_type: &ResourceType) -> Result<ResourceSchema, FetchError> {
    let profile = session.profile();
    let out = aws_sdk_cloudformation::Client::new(session.home_config())
        .describe_type()
        .r#type(RegistryType::Resource)
        .type_name(resource_type.as_str())
        .send()
        .await
        .map_err(|e| classify(profile, OP_DESCRIBE, &e))?;
    let schema = out.schema().ok_or_else(|| FetchError::bad_data(profile, OP_DESCRIBE, "no schema"))?;
    ResourceSchema::parse(resource_type.clone(), schema).map_err(|e| FetchError::bad_data(profile, OP_DESCRIBE, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(name: &str) -> Region {
        let Ok(r) = Region::new(name) else { panic!("valid region") };
        r
    }

    #[test]
    fn rules_on_one_type_share_a_scan() {
        let rules: Vec<AuditRule> =
            hawkins_core::example_rules().iter().filter_map(|d| AuditRule::new(d).ok()).collect();
        let all: BTreeSet<Region> = [region("us-east-1"), region("eu-west-1")].into_iter().collect();
        let scans = plan_scans(&rules, &all);
        let instance_scans: Vec<&Vec<AuditRule>> =
            scans.iter().filter(|(k, _)| k.resource_type.as_str() == "AWS::EC2::Instance").map(|(_, g)| g).collect();
        // Three instance rules, two regions: two scans of three rules each.
        assert_eq!(instance_scans.len(), 2);
        assert!(instance_scans.iter().all(|g| g.len() == 3));
        // The S3 example is set to one region.
        let s3: Vec<&ScanKey> = scans.keys().filter(|k| k.resource_type.as_str() == "AWS::S3::Bucket").collect();
        assert_eq!(s3.len(), 1);
        assert!(s3.iter().all(|k| k.region.as_str() == "us-east-1"));
    }

    #[test]
    fn failed_reads_are_counted_and_stop_in_a_row() {
        let Ok(profile) = ProfileName::new("dev") else { panic!("valid") };
        let err = FetchError::bad_data(&profile, OP_GET, "broken");
        let mut failed = FailedReads::default();
        assert_eq!(failed.summary(3), None);
        failed.record("a", &err);
        failed.in_a_row = 0;
        failed.record("b", &err);
        assert!(!failed.should_stop());
        let Some(text) = failed.summary(8) else { panic!("summary") };
        assert!(text.starts_with("could not read 2 of 10 resources. First: a: "), "{text}");
        for id in ["c", "d", "e", "f"] {
            failed.record(id, &err);
        }
        assert!(failed.should_stop());
    }

    #[test]
    fn missing_properties_read_as_empty_object() {
        let Ok(profile) = ProfileName::new("dev") else { panic!("valid") };
        assert_eq!(parse_props(&profile, OP_LIST, None).ok(), Some(Value::Object(serde_json::Map::new())));
        assert!(parse_props(&profile, OP_LIST, Some("{\"a\":1}")).is_ok());
        assert!(matches!(parse_props(&profile, OP_LIST, Some("{")), Err(FetchError::BadData { .. })));
    }

    fn tally(scans: u32, denied_scans: u32, region_code: &str) -> RegionTally {
        let denied = (0..denied_scans).map(|_| ScanError::new(None, Some(region(region_code)), "denied")).collect();
        RegionTally { scans, denied_scans, denied }
    }

    #[test]
    fn regions_that_deny_everything_are_skipped_not_errors() {
        let by_region: BTreeMap<Region, RegionTally> = [
            (region("us-east-1"), tally(3, 1, "us-east-1")),
            (region("ap-south-1"), tally(3, 3, "ap-south-1")),
            (region("eu-north-1"), tally(2, 2, "eu-north-1")),
        ]
        .into_iter()
        .collect();
        let (refused, errors) = split_refused(by_region);
        assert_eq!(refused, [region("ap-south-1"), region("eu-north-1")].into_iter().collect());
        // A denial in a region that works for other types is a real permission gap.
        assert_eq!(errors.len(), 1);
        assert!(errors.iter().all(|e| e.region() == Some(&region("us-east-1"))));
    }

    #[test]
    fn if_every_region_denies_it_stays_an_error() {
        let by_region: BTreeMap<Region, RegionTally> =
            [(region("us-east-1"), tally(2, 2, "us-east-1")), (region("eu-west-1"), tally(1, 1, "eu-west-1"))]
                .into_iter()
                .collect();
        let (refused, errors) = split_refused(by_region);
        assert!(refused.is_empty());
        assert_eq!(errors.len(), 3);
    }
}
