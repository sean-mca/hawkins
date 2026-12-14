//! Saved audit rules.
//!
//! Stored as JSON in `~/Library/Application Support/Hawkins/audit.json`. The file is read
//! through [`AuditConfig`]'s own validation, so a bad file is reported, never half used.

use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use hawkins_core::AuditConfig;
use thiserror::Error;

const DIR: &str = "Library/Application Support/Hawkins";
const FILE: &str = "audit.json";

/// Why rules could not be read or saved.
#[derive(Debug, Error)]
pub(crate) enum StoreError {
    /// `HOME` is not set.
    #[error("HOME is not set, so hawkins cannot find its settings folder")]
    NoHome,
    /// The file exists but could not be read.
    #[error("could not read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// The file is not a valid rule file (for example, one from an older Hawkins).
    #[error("{path} is not a valid rule file")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    /// Writing or moving a file failed.
    #[error("could not write {path}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// The rules could not be turned into JSON.
    #[error("could not encode rules")]
    Encode(#[source] serde_json::Error),
}

/// Error text with its causes, for display.
pub(crate) fn describe(e: &StoreError) -> String {
    let mut text = e.to_string();
    let mut next = std::error::Error::source(e);
    while let Some(cause) = next {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        next = cause.source();
    }
    text
}

fn file_path() -> Result<PathBuf, StoreError> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).ok_or(StoreError::NoHome)?;
    Ok(Path::new(&home).join(DIR).join(FILE))
}

/// Reads saved rules. No file means no rules.
///
/// # Errors
///
/// Returns a [`StoreError`] if the file cannot be read or is not a valid rule file.
pub(crate) fn load() -> Result<AuditConfig, StoreError> {
    load_from(&file_path()?)
}

fn load_from(path: &Path) -> Result<AuditConfig, StoreError> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|source| StoreError::Parse { path: path.to_path_buf(), source }),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(AuditConfig::default()),
        Err(source) => Err(StoreError::Read { path: path.to_path_buf(), source }),
    }
}

/// Saves rules. Writes a temporary file first, then renames it over the old one, so a crash
/// never leaves a half-written file.
///
/// # Errors
///
/// Returns a [`StoreError`] if the folder or file cannot be written.
pub(crate) fn save(config: &AuditConfig) -> Result<PathBuf, StoreError> {
    let path = file_path()?;
    save_to(&path, config)?;
    Ok(path)
}

fn save_to(path: &Path, config: &AuditConfig) -> Result<(), StoreError> {
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    std::fs::create_dir_all(&dir).map_err(|source| StoreError::Write { path: dir.clone(), source })?;
    let mut body = serde_json::to_string_pretty(config).map_err(StoreError::Encode)?;
    body.push('\n');
    let temp = dir.join(format!("{FILE}.tmp"));
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(body.as_bytes())?;
        file.sync_all()
    };
    write().map_err(|source| StoreError::Write { path: temp.clone(), source })?;
    std::fs::rename(&temp, path).map_err(|source| StoreError::Write { path: path.to_path_buf(), source })
}

/// Moves an unreadable rule file aside to a free `audit.json.bak` name, so the user can start
/// fresh without losing it. Returns where it went.
///
/// # Errors
///
/// Returns a [`StoreError`] if the file cannot be moved.
pub(crate) fn set_aside() -> Result<PathBuf, StoreError> {
    set_aside_at(&file_path()?)
}

fn set_aside_at(path: &Path) -> Result<PathBuf, StoreError> {
    for n in 1..=999_u32 {
        let name = if n == 1 { format!("{FILE}.bak") } else { format!("{FILE}.{n}.bak") };
        let target = path.with_file_name(name);
        if target.exists() {
            continue;
        }
        return std::fs::rename(path, &target)
            .map(|()| target)
            .map_err(|source| StoreError::Write { path: path.to_path_buf(), source });
    }
    Err(StoreError::Write { path: path.to_path_buf(), source: std::io::Error::other("no free backup name") })
}

#[cfg(test)]
mod tests {
    use hawkins_core::{AuditRule, example_rules};

    use super::*;

    /// A fresh folder under the system temp dir, removed when dropped.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("hawkins-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rules_round_trip_through_the_file() {
        let dir = TempDir::new("round-trip");
        let path = dir.0.join(FILE);
        assert_eq!(load_from(&path).ok(), Some(AuditConfig::default()), "no file means no rules");
        let rules: Result<Vec<_>, _> = example_rules().iter().map(AuditRule::new).collect();
        let Some(config) = rules.ok().and_then(|r| AuditConfig::new(r).ok()) else { panic!("examples valid") };
        assert!(save_to(&path, &config).is_ok());
        assert_eq!(load_from(&path).ok(), Some(config));
    }

    #[test]
    fn a_bad_file_is_reported_and_can_be_set_aside() {
        let dir = TempDir::new("bad-file");
        let path = dir.0.join(FILE);
        assert!(std::fs::create_dir_all(&dir.0).is_ok());
        assert!(std::fs::write(&path, r#"{"disabled":[],"limits":{}}"#).is_ok());
        assert!(matches!(load_from(&path), Err(StoreError::Parse { .. })));
        let Ok(moved) = set_aside_at(&path) else { panic!("moves") };
        assert!(moved.ends_with("audit.json.bak"));
        assert_eq!(load_from(&path).ok(), Some(AuditConfig::default()));
    }
}
