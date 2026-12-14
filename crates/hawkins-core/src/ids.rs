//! Validated names and identifiers: AWS profile names, account IDs, regions.

use std::fmt;

use thiserror::Error;

/// Longest profile name Hawkins accepts.
const MAX_PROFILE_LEN: usize = 128;

/// Why an identifier was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum IdError {
    /// Not a usable AWS CLI profile name.
    #[error("invalid profile name: {0:?}")]
    Profile(String),
    /// Not a 12-digit AWS account ID.
    #[error("invalid account id: {0:?}")]
    Account(String),
    /// Not an AWS region code such as `us-east-1`.
    #[error("invalid region: {0:?}")]
    Region(String),
}

/// A named profile from `~/.aws/config` or `~/.aws/credentials`.
///
/// Non-empty, at most 128 characters, no leading or trailing spaces,
/// no control characters, and no `[` or `]`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProfileName(String);

impl ProfileName {
    /// Validates a profile name.
    ///
    /// # Errors
    ///
    /// Returns [`IdError::Profile`] if the name breaks a rule above.
    pub fn new(name: &str) -> Result<Self, IdError> {
        let valid = !name.is_empty()
            && name.len() <= MAX_PROFILE_LEN
            && name.trim() == name
            && !name.chars().any(|c| c.is_control() || c == '[' || c == ']');
        if valid {
            Ok(Self(name.to_owned()))
        } else {
            Err(IdError::Profile(name.to_owned()))
        }
    }

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProfileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A 12-digit AWS account ID.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountId(String);

impl AccountId {
    /// Validates an account ID.
    ///
    /// # Errors
    ///
    /// Returns [`IdError::Account`] unless the text is exactly 12 ASCII digits.
    pub fn new(id: &str) -> Result<Self, IdError> {
        if id.len() == 12 && id.bytes().all(|b| b.is_ascii_digit()) {
            Ok(Self(id.to_owned()))
        } else {
            Err(IdError::Account(id.to_owned()))
        }
    }

    /// The ID as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An AWS region code such as `us-east-1`.
///
/// Lowercase ASCII letters, digits, and hyphens; starts with a letter; at most 32 characters.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Region(String);

impl Region {
    /// Validates a region code.
    ///
    /// # Errors
    ///
    /// Returns [`IdError::Region`] if the code breaks a rule above.
    pub fn new(code: &str) -> Result<Self, IdError> {
        let valid = code.len() <= 32
            && code.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
            && code
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if valid {
            Ok(Self(code.to_owned()))
        } else {
            Err(IdError::Region(code.to_owned()))
        }
    }

    /// The code as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Region {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_rules() {
        assert!(ProfileName::new("minerva-prod").is_ok());
        assert!(ProfileName::new("Team Admin").is_ok());
        for bad in ["", " lead", "trail ", "a]b", "a\nb"] {
            assert!(ProfileName::new(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn account_rules() {
        assert!(AccountId::new("123456789012").is_ok());
        assert!(AccountId::new("12345678901").is_err());
        assert!(AccountId::new("12345678901a").is_err());
    }

    #[test]
    fn region_rules() {
        assert!(Region::new("us-east-1").is_ok());
        assert!(Region::new("US-EAST-1").is_err());
        assert!(Region::new("-east").is_err());
        assert!(Region::new("").is_err());
    }
}
