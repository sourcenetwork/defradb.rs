//! Sets one variable in the secret file, keeping every other line.

use std::fs;
use std::io;
use std::path::Path;

use super::replace_file::{self, Access};
use crate::error::{Error, Result};

/// Whether `line` sets `key`, in any form the secret file reader accepts:
/// leading spaces, an `export ` prefix, spaces around the `=`.
fn sets(line: &str, key: &str) -> bool {
    let line = line.trim_start();
    let line = line
        .strip_prefix("export ")
        .map(str::trim_start)
        .unwrap_or(line);
    line.split_once('=')
        .is_some_and(|(name, _)| name.trim() == key)
}

/// Writes `key=value` into the file at `path`: replaces the first line that
/// sets `key` and drops any later ones, or appends the line, or creates the
/// file (readable by its owner only).
pub(crate) fn set(path: &Path, key: &str, value: &str) -> Result<()> {
    let line = format!("{key}={}", quote(value));
    let existing = match fs::read_to_string(path) {
        Ok(contents) => Some(contents),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(source) => {
            return Err(Error::ReadSecretFile {
                path: path.to_path_buf(),
                source,
            })
        }
    };

    let mut lines: Vec<String> = Vec::new();
    let mut found = false;
    for existing_line in existing.iter().flat_map(|contents| contents.lines()) {
        if !sets(existing_line, key) {
            lines.push(existing_line.to_owned());
        } else if !found {
            lines.push(line.clone());
            found = true;
        }
    }
    if !found {
        lines.push(line);
    }

    write_private(path, &(lines.join("\n") + "\n"))
}

/// `value` as the secret file reads it back unchanged: bare when it can be,
/// double-quoted when it holds a space, `#`, a quote or a backslash.
fn quote(value: &str) -> String {
    let bare = !value
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '#' | '"' | '\'' | '\\'));
    if bare {
        return value.to_owned();
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Writes `contents` to `path` without the secret ever being in a file
/// another local user can open. Writing into `path` and narrowing its
/// permissions afterwards would leave a window, and an existing `path` may be
/// readable by anyone.
fn write_private(path: &Path, contents: &str) -> Result<()> {
    replace_file::replace(path, contents, Access::OwnerOnly).map_err(|source| Error::CreateFile {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
#[path = "../../../tests/wizard/env_file.rs"]
mod tests;
