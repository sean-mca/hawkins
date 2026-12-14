//! Runs the user's audit rules through the AWS Cloud Control API.
//!
//! Cloud Control lists any CloudFormation resource type with one call shape, so Hawkins needs
//! no code per service. Each (rule, region) pair runs as its own task, a few at a time; one
//! failing pair is kept in [`AuditReport::errors`] and the rest still count.
//!
//! Every call here only reads. Cloud Control and the CloudFormation registry are free to call;
//! AWS may still bill the reads it makes on the services behind them as normal API use.

use std::collections::BTreeSet;
use std::sync::Arc;

use aws_config::SdkConfig;
use aws_sdk_cloudcontrol::Client as CloudControl;
use aws_sdk_cloudformation::types::{Category, DeprecatedStatus, ProvisioningType, RegistryType, TypeFilters, Visibility};
use hawkins_core::{
    AuditConfig, AuditReport, AuditRule, Date, Finding, ProfileName, Region, RegionScope, ResourceSchema, ResourceType,
    RuleId, ScanError,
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
/// Rule-region pairs scanned at the same time. Cloud Control throttles bursts.
const MAX_PARALLEL: usize = 8;
/// Most resources one rule reads in one region, so a broad rule cannot run for hours.
pub const MAX_RESOURCES_PER_SCAN: usize = 10_000;

/// Runs every enabled rule in `config`, each in its regions.
///
/// Rules set to every region use the regions enabled for the account.
///
/// # Errors
///
/// Returns a [`FetchError`] only if the region list is needed and cannot be read. Any other
/// failure is kept in [`AuditReport::errors`].
pub async fn fetch_audit(session: &Session, today: Date, config: &AuditConfig) -> Result<AuditReport, FetchError> {
    let rules: Vec<AuditRule> = config.enabled().cloned().collect();
    let needs_all = rules.iter().any(|r| matches!(r.regions(), RegionScope::All));
    let all_regions = if needs_all { enabled_regions(session).await? } else { BTreeSet::new() };

    let limit = Arc::new(Semaphore::new(MAX_PARALLEL));
    let mut tasks = JoinSet::new();
    for rule in &rules {
        let regions: Vec<Region> = match rule.regions() {
            RegionScope::Only(set) => set.iter().cloned().collect(),
            // `RegionScope` may grow; anything else means every region.
            _ => all_regions.iter().cloned().collect(),
        };
        for region in regions {
            let sdk = session.in_region(&region);
            let rule = rule.clone();
            let profile = session.profile().clone();
            let limit = Arc::clone(&limit);
            tasks.spawn(async move {
                // The semaphore is never closed, so acquiring only waits.
                let _permit = limit.acquire_owned().await;
                let result = scan(&profile, &rule, &region, &sdk, today).await;
                (rule.id().clone(), region, result)
            });
        }
    }

    let mut findings = Vec::new();
    let mut errors = Vec::new();
    let mut checked: u64 = 0;
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok((id, region, Ok(out))) => {
                checked = checked.saturating_add(out.checked);
                if out.truncated {
                    let text = format!("stopped after {MAX_RESOURCES_PER_SCAN} resources; narrow the rule's regions or filter");
                    errors.push(ScanError::new(Some(id), Some(region), &text));
                }
                findings.extend(out.findings);
            }
            Ok((id, region, Err(e))) => errors.push(ScanError::new(Some(id), Some(region), &e.to_string())),
            Err(join) => errors.push(ScanError::new(None, None, &format!("scan task stopped: {join}"))),
        }
    }
    let ran: BTreeSet<RuleId> = rules.iter().map(|r| r.id().clone()).collect();
    Ok(AuditReport::new(findings, ran, checked, errors))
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

/// What one rule found in one region.
#[derive(Debug, Default)]
struct ScanOut {
    findings: Vec<Finding>,
    checked: u64,
    truncated: bool,
}

async fn scan(
    profile: &ProfileName,
    rule: &AuditRule,
    region: &Region,
    sdk: &SdkConfig,
    today: Date,
) -> Result<ScanOut, FetchError> {
    let client = CloudControl::new(sdk);
    let mut pages = client
        .list_resources()
        .type_name(rule.resource_type().as_str())
        .set_resource_model(rule.list_filter().map(str::to_owned))
        .into_paginator()
        .send();
    let mut out = ScanOut::default();
    let mut seen: usize = 0;
    'pages: while let Some(page) = pages.next().await {
        let page = page.map_err(|e| classify(profile, OP_LIST, &e))?;
        for resource in page.resource_descriptions() {
            if seen >= MAX_RESOURCES_PER_SCAN {
                out.truncated = true;
                break 'pages;
            }
            let Some(id) = resource.identifier().filter(|i| !i.is_empty()) else { continue };
            seen += 1;
            let props = if rule.full_details() {
                match read_full(&client, profile, rule.resource_type(), id).await? {
                    Some(props) => props,
                    // Deleted between the list and the read.
                    None => continue,
                }
            } else {
                parse_props(profile, OP_LIST, resource.properties())?
            };
            out.checked = out.checked.saturating_add(1);
            if rule.matches(&props, today) {
                let finding = Finding::new(rule, region.clone(), id, &rule.describe(&props), &props)
                    .map_err(|e| FetchError::bad_data(profile, OP_LIST, e.to_string()))?;
                out.findings.push(finding);
            }
        }
    }
    Ok(out)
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

    #[test]
    fn missing_properties_read_as_empty_object() {
        let Ok(profile) = ProfileName::new("dev") else { panic!("valid") };
        assert_eq!(parse_props(&profile, OP_LIST, None).ok(), Some(Value::Object(serde_json::Map::new())));
        assert!(parse_props(&profile, OP_LIST, Some("{\"a\":1}")).is_ok());
        assert!(matches!(parse_props(&profile, OP_LIST, Some("{")), Err(FetchError::BadData { .. })));
    }
}
