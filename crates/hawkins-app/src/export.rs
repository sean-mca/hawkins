//! Saves CSV exports to the user's Downloads folder.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use hawkins_core::Date;
use thiserror::Error;

/// Highest `-N` suffix tried before giving up on a free file name.
const MAX_SUFFIX: u32 = 999;

/// Why an export could not be saved.
#[derive(Debug, Error)]
pub enum ExportError {
    /// `HOME` is not set, so there is no Downloads folder to write to.
    #[error("HOME is not set, so hawkins cannot find the Downloads folder")]
    NoHome,
    /// Every candidate file name was taken.
    #[error("no free file name for {0} in Downloads")]
    NoFreeName(String),
    /// Writing the file failed.
    #[error("could not write {path}")]
    Write {
        /// File that failed.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
}

/// Writes `body` to `~/Downloads/hawkins-VIEW-NAME-DATE.csv` and returns the path.
/// `name` is a profile name, or `all-profiles` for a joined file.
///
/// An existing file is never overwritten: a `-2`, `-3`, ... suffix is added instead.
///
/// # Errors
///
/// Returns an [`ExportError`] if `HOME` is unset or the file cannot be written.
pub fn save_csv(view: &str, name: &str, today: Date, body: &str) -> Result<PathBuf, ExportError> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).ok_or(ExportError::NoHome)?;
    let dir = Path::new(&home).join("Downloads");
    std::fs::create_dir_all(&dir).map_err(|source| ExportError::Write { path: dir.clone(), source })?;
    let stem = file_stem(view, name, today);
    for n in 1..=MAX_SUFFIX {
        let name = if n == 1 { format!("{stem}.csv") } else { format!("{stem}-{n}.csv") };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                return file
                    .write_all(body.as_bytes())
                    .and_then(|()| file.sync_all())
                    .map(|()| path.clone())
                    .map_err(|source| ExportError::Write { path, source });
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(source) => return Err(ExportError::Write { path, source }),
        }
    }
    Err(ExportError::NoFreeName(stem))
}

/// Shows the file selected in a Finder window. Errors are only logged: this is a convenience.
pub fn reveal_in_finder(path: &Path) {
    match std::process::Command::new("/usr/bin/open").arg("-R").arg(path).spawn() {
        // Reap the short-lived `open` process off the UI thread so it does not linger.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => eprintln!("could not open Finder for {}: {e}", path.display()),
    }
}

/// `hawkins-VIEW-PROFILE-DATE`, with any character outside `[A-Za-z0-9_-]` in the
/// name replaced by `_`, so the name is always a single safe path part.
fn file_stem(view: &str, name: &str, today: Date) -> String {
    let safe: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' })
        .collect();
    format!("hawkins-{view}-{safe}-{today}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stem_replaces_unsafe_profile_characters() {
        let Ok(today) = Date::new(2026, 12, 14) else { panic!("fixture valid") };
        assert_eq!(file_stem("audit", "../a b/c", today), "hawkins-audit-___a_b_c-2026-12-14");
    }
}
