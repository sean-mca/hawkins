//! Finds the named profiles in the user's AWS CLI config files.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use hawkins_core::ProfileName;

use crate::error::ProfileError;

/// Which AWS file a text came from. The two files name sections differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileKind {
    /// `~/.aws/config`: `[default]` and `[profile NAME]`.
    Config,
    /// `~/.aws/credentials`: `[NAME]`.
    Credentials,
}

/// Lists every profile in `~/.aws/config` and `~/.aws/credentials`, sorted.
///
/// Honors `AWS_CONFIG_FILE` and `AWS_SHARED_CREDENTIALS_FILE`, like the AWS CLI.
/// A missing file counts as empty.
///
/// # Errors
///
/// Returns [`ProfileError::Read`] if a file exists but cannot be read.
pub fn discover_profiles() -> Result<BTreeSet<ProfileName>, ProfileError> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let config = std::env::var_os("AWS_CONFIG_FILE")
        .map_or_else(|| home.join(".aws").join("config"), PathBuf::from);
    let credentials = std::env::var_os("AWS_SHARED_CREDENTIALS_FILE")
        .map_or_else(|| home.join(".aws").join("credentials"), PathBuf::from);

    let mut profiles = read_sections(&config, FileKind::Config)?;
    profiles.extend(read_sections(&credentials, FileKind::Credentials)?);
    Ok(profiles)
}

fn read_sections(path: &Path, kind: FileKind) -> Result<BTreeSet<ProfileName>, ProfileError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(parse_sections(&text, kind)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(source) => Err(ProfileError::Read { path: path.to_owned(), source }),
    }
}

/// Pulls profile names out of the text of one AWS file.
///
/// Sections that are not profiles (such as `[sso-session x]` or `[services x]`) and
/// names that fail [`ProfileName::new`] are skipped.
#[must_use]
pub fn parse_sections(text: &str, kind: FileKind) -> BTreeSet<ProfileName> {
    text.lines()
        .filter_map(|line| {
            let header = line.trim().strip_prefix('[')?.strip_suffix(']')?.trim();
            let name = match kind {
                FileKind::Credentials => header,
                FileKind::Config if header == "default" => header,
                FileKind::Config => header.strip_prefix("profile")?.strip_prefix([' ', '\t'])?.trim(),
            };
            ProfileName::new(name).ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(set: &BTreeSet<ProfileName>) -> Vec<&str> {
        set.iter().map(ProfileName::as_str).collect()
    }

    #[test]
    fn config_file_sections() {
        let text = "\
[default]
region = us-east-1

[profile prod]
sso_session = corp
# [profile commented]
[sso-session corp]
sso_start_url = https://example.awsapps.com/start
[profile  staging ]
[services local]
[profileless]
";
        assert_eq!(names(&parse_sections(text, FileKind::Config)), ["default", "prod", "staging"]);
    }

    #[test]
    fn credentials_file_sections() {
        let text = "[default]\naws_access_key_id = x\n[legacy]\n";
        assert_eq!(names(&parse_sections(text, FileKind::Credentials)), ["default", "legacy"]);
    }
}
