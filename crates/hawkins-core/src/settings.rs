//! App settings the user picks once, such as where audit rules look by default.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::ids::Region;

const SETTINGS_VERSION: u32 = 1;
/// Most regions in a chosen list.
pub const MAX_CHOSEN_REGIONS: usize = 64;

/// Why settings were rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum SettingsError {
    /// The file is from another Hawkins version.
    #[error("settings version {0} is not supported")]
    UnknownVersion(u32),
    /// "Chosen regions" with no regions.
    #[error("pick at least one region")]
    NoRegions,
    /// Too many regions.
    #[error("pick at most {MAX_CHOSEN_REGIONS} regions")]
    TooManyRegions,
    /// A region code is not valid.
    #[error("{0} is not a region code")]
    BadRegion(String),
    /// The mode name is unknown.
    #[error("unknown region mode {0:?}")]
    UnknownMode(String),
}

/// Where audit rules with no regions of their own look.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum AuditRegions {
    /// The region set in the AWS profile (`region =` in `~/.aws/config`).
    /// A profile with no region uses `us-east-1`.
    #[default]
    ProfileDefault,
    /// Every region enabled for the account.
    AllEnabled,
    /// Only these regions. Never empty.
    Chosen(BTreeSet<Region>),
}

impl AuditRegions {
    /// A chosen list of regions.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::NoRegions`] for an empty list, and
    /// [`SettingsError::TooManyRegions`] past [`MAX_CHOSEN_REGIONS`].
    pub fn chosen(regions: BTreeSet<Region>) -> Result<Self, SettingsError> {
        if regions.is_empty() {
            return Err(SettingsError::NoRegions);
        }
        if regions.len() > MAX_CHOSEN_REGIONS {
            return Err(SettingsError::TooManyRegions);
        }
        Ok(Self::Chosen(regions))
    }

    /// The mode name used in the settings file: `profile`, `all`, or `chosen`.
    #[must_use]
    pub const fn mode(&self) -> &'static str {
        match self {
            Self::ProfileDefault => "profile",
            Self::AllEnabled => "all",
            Self::Chosen(_) => "chosen",
        }
    }

    /// The chosen regions, empty for the other modes.
    #[must_use]
    pub fn regions(&self) -> BTreeSet<Region> {
        match self {
            Self::Chosen(set) => set.clone(),
            Self::ProfileDefault | Self::AllEnabled => BTreeSet::new(),
        }
    }

    fn from_parts(mode: &str, regions: &[String]) -> Result<Self, SettingsError> {
        let parsed = || -> Result<BTreeSet<Region>, SettingsError> {
            regions.iter().map(|r| Region::new(r).map_err(|_| SettingsError::BadRegion(r.clone()))).collect()
        };
        match mode {
            "profile" => Ok(Self::ProfileDefault),
            "all" => Ok(Self::AllEnabled),
            "chosen" => Self::chosen(parsed()?),
            other => Err(SettingsError::UnknownMode(other.to_owned())),
        }
    }
}

impl fmt::Display for AuditRegions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProfileDefault => f.write_str("each profile's default region"),
            Self::AllEnabled => f.write_str("every enabled region"),
            Self::Chosen(set) => {
                let names: Vec<&str> = set.iter().map(Region::as_str).collect();
                f.write_str(&names.join(", "))
            }
        }
    }
}

/// Saved app settings (`settings.json`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "RawSettings", into = "RawSettings")]
pub struct Settings {
    audit_regions: AuditRegions,
}

impl Settings {
    /// Builds settings.
    #[must_use]
    pub const fn new(audit_regions: AuditRegions) -> Self {
        Self { audit_regions }
    }

    /// Where audit rules with no regions of their own look.
    #[must_use]
    pub const fn audit_regions(&self) -> &AuditRegions {
        &self.audit_regions
    }
}

/// The settings file. Only used to read and write [`Settings`].
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSettings {
    version: u32,
    audit_regions: RawRegions,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRegions {
    mode: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    regions: Vec<String>,
}

impl TryFrom<RawSettings> for Settings {
    type Error = SettingsError;

    fn try_from(raw: RawSettings) -> Result<Self, Self::Error> {
        if raw.version != SETTINGS_VERSION {
            return Err(SettingsError::UnknownVersion(raw.version));
        }
        Ok(Self::new(AuditRegions::from_parts(&raw.audit_regions.mode, &raw.audit_regions.regions)?))
    }
}

impl From<Settings> for RawSettings {
    fn from(settings: Settings) -> Self {
        let regions = settings.audit_regions.regions().iter().map(|r| r.as_str().to_owned()).collect();
        Self { version: SETTINGS_VERSION, audit_regions: RawRegions { mode: settings.audit_regions.mode().to_owned(), regions } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(code: &str) -> Region {
        match Region::new(code) {
            Ok(r) => r,
            Err(e) => panic!("{code}: {e}"),
        }
    }

    #[test]
    fn settings_round_trip() {
        let chosen = AuditRegions::chosen([region("us-west-2"), region("eu-west-1")].into_iter().collect());
        let Ok(chosen) = chosen else { panic!("valid") };
        for value in [AuditRegions::ProfileDefault, AuditRegions::AllEnabled, chosen] {
            let settings = Settings::new(value);
            let Ok(text) = serde_json::to_string(&settings) else { panic!("encodes") };
            let back: Result<Settings, _> = serde_json::from_str(&text);
            assert_eq!(back.ok(), Some(settings), "{text}");
        }
    }

    #[test]
    fn bad_settings_are_rejected() {
        for text in [
            r#"{"version":2,"audit_regions":{"mode":"all"}}"#,
            r#"{"version":1,"audit_regions":{"mode":"chosen"}}"#,
            r#"{"version":1,"audit_regions":{"mode":"chosen","regions":["US EAST"]}}"#,
            r#"{"version":1,"audit_regions":{"mode":"global"}}"#,
            r#"{"version":1,"audit_regions":{"mode":"all"},"extra":1}"#,
        ] {
            assert!(serde_json::from_str::<Settings>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn default_is_profile_region() {
        assert_eq!(Settings::default().audit_regions(), &AuditRegions::ProfileDefault);
    }
}
