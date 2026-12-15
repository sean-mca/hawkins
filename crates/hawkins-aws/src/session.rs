//! One signed-in AWS profile.

use aws_config::retry::RetryConfig;
use aws_config::{BehaviorVersion, Region as SdkRegion, SdkConfig};
use hawkins_core::{AccountId, ProfileName, Region};

use crate::error::{FetchError, classify};

/// Cost Explorer and Budgets are global services served from `us-east-1`.
const BILLING_REGION: &str = "us-east-1";
/// Attempts per call, including the first. The SDK backs off between them.
const MAX_ATTEMPTS: u32 = 3;
const OP: &str = "sts:GetCallerIdentity";

/// A loaded AWS profile with its verified account ID.
///
/// Credentials come from the profile as the AWS CLI would load them,
/// including SSO (`aws sso login --profile NAME`).
#[derive(Debug, Clone)]
pub struct Session {
    profile: ProfileName,
    account: AccountId,
    /// The region the profile sets, before the `us-east-1` fallback.
    profile_region: Option<Region>,
    /// The region `config` points at: the profile's, or `us-east-1`.
    default_region: Region,
    config: SdkConfig,
}

impl Session {
    /// Loads a profile and checks its credentials with `sts:GetCallerIdentity`.
    ///
    /// # Errors
    ///
    /// Returns [`FetchError::Refused`] for missing or expired credentials,
    /// [`FetchError::Infra`] for network trouble, and [`FetchError::BadData`] if
    /// STS returns no valid account ID.
    pub async fn connect(profile: ProfileName) -> Result<Self, FetchError> {
        let loaded = aws_config::defaults(BehaviorVersion::latest())
            .profile_name(profile.as_str())
            .retry_config(RetryConfig::standard().with_max_attempts(MAX_ATTEMPTS))
            .load()
            .await;
        let profile_region = loaded.region().and_then(|r| Region::new(r.as_ref()).ok());
        // A profile without a region still works: STS and billing calls go to us-east-1.
        let config = if loaded.region().is_some() {
            loaded
        } else {
            loaded.to_builder().region(SdkRegion::from_static(BILLING_REGION)).build()
        };

        let home = config.region().map_or(BILLING_REGION, SdkRegion::as_ref);
        let default_region =
            Region::new(home).map_err(|e| FetchError::bad_data(&profile, "profile region", e.to_string()))?;

        let identity = aws_sdk_sts::Client::new(&config)
            .get_caller_identity()
            .send()
            .await
            .map_err(|e| classify(&profile, OP, &e))?;
        let raw = identity
            .account()
            .ok_or_else(|| FetchError::bad_data(&profile, OP, "no account id"))?;
        let account = AccountId::new(raw).map_err(|e| FetchError::bad_data(&profile, OP, e.to_string()))?;
        Ok(Self { profile, account, profile_region, default_region, config })
    }

    /// The profile name.
    #[must_use]
    pub const fn profile(&self) -> &ProfileName {
        &self.profile
    }

    /// The account the credentials belong to.
    #[must_use]
    pub const fn account(&self) -> &AccountId {
        &self.account
    }

    /// The profile's home region, from its config.
    #[must_use]
    pub fn home_region(&self) -> Option<&str> {
        self.config.region().map(SdkRegion::as_ref)
    }

    /// The region set in the profile (`region =` in `~/.aws/config`, or `AWS_REGION`),
    /// if any.
    #[must_use]
    pub const fn profile_region(&self) -> Option<&Region> {
        self.profile_region.as_ref()
    }

    /// The profile's region, or `us-east-1` if it sets none.
    #[must_use]
    pub const fn default_region(&self) -> &Region {
        &self.default_region
    }

    /// SDK config pointed at the billing region.
    pub(crate) fn billing_config(&self) -> SdkConfig {
        self.in_region_str(BILLING_REGION)
    }

    /// SDK config pointed at the profile's home region.
    pub(crate) const fn home_config(&self) -> &SdkConfig {
        &self.config
    }

    /// SDK config pointed at `region`.
    pub(crate) fn in_region(&self, region: &Region) -> SdkConfig {
        self.in_region_str(region.as_str())
    }

    fn in_region_str(&self, region: &str) -> SdkConfig {
        self.config.to_builder().region(SdkRegion::new(region.to_owned())).build()
    }
}
