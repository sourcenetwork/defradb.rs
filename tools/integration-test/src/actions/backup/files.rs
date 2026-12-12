//! The block backup files a test writes and reads back by name, kept in one
//! directory for the whole test, and what each holds as a test reads it.

use std::path::PathBuf;
use std::sync::Arc;

use regolith::sync::OnceCell;
use serde_json::{json, Value};
use tempfile::TempDir;

use crate::scenario::Failure;

/// The name a backup is kept under when the action names none.
pub(crate) const DEFAULT_BACKUP: &str = "backup.car";

/// The test's backup files. Shared by every clone of the state.
#[derive(Clone, Default)]
pub struct BackupFiles(Arc<OnceCell<TempDir>>);

impl BackupFiles {
    /// Where the backup `name` is kept (`backup.car` for an empty name),
    /// under a directory that does not exist when `missing` is set.
    pub(crate) fn path(&self, name: &str, missing: bool) -> crate::Result<PathBuf> {
        let dir = match self.0.get() {
            Some(dir) => dir,
            None => {
                let dir = tempfile::tempdir().map_err(|e| {
                    Failure::operation(format!("could not make a backup directory: {e}"))
                })?;
                let _ = self.0.set(dir);
                self.0.get().expect("the backup directory was just set")
            }
        };
        let name = match name.is_empty() {
            true => DEFAULT_BACKUP,
            false => name,
        };
        Ok(match missing {
            true => dir.path().join("missing").join(name),
            false => dir.path().join(name),
        })
    }
}

/// What `defradb backup inspect` prints, as a test compares it: the backup's
/// kind, the collections chosen (`"all"` or their names) and each collection
/// it holds with its document count. Times, sizes and CIDs, which change
/// from run to run, are left out.
pub(crate) fn summary(inspection: &str) -> crate::Result<Value> {
    let mut kind = Value::Null;
    let mut chosen = Value::Null;
    let mut holds = Vec::new();
    for line in inspection.lines() {
        if let Some(value) = line.strip_prefix("kind: ") {
            kind = json!(value);
        } else if let Some(value) = line.strip_prefix("collections: ") {
            chosen = match value {
                "all" => json!("all"),
                names => json!(names.split(", ").collect::<Vec<_>>()),
            };
        } else if let Some(rest) = line.strip_prefix("collection ") {
            let unreadable = || Failure::operation(format!("unreadable inspect line: {line}"));
            let (named, counts) = rest.split_once(": ").ok_or_else(unreadable)?;
            let (name, _id) = named.rsplit_once(' ').ok_or_else(unreadable)?;
            let documents: u64 = counts
                .split_once(" documents")
                .and_then(|(count, _)| count.parse().ok())
                .ok_or_else(unreadable)?;
            holds.push(json!({ "name": name, "documents": documents }));
        }
    }
    Ok(json!({ "kind": kind, "collections": chosen, "holds": holds }))
}

/// [`summary`] of the backup file at `path`, read in this process.
pub(crate) fn inspect_file(path: &std::path::Path) -> crate::Result<Value> {
    let bytes =
        std::fs::read(path).map_err(|e| Failure::operation(format!("failed to open file: {e}")))?;
    let mut inspector = db::backup::Inspector::new().map_err(backup_failure)?;
    inspector.feed(&bytes).map_err(backup_failure)?;
    summary(&inspector.finish().map_err(backup_failure)?.to_string())
}

pub(crate) fn backup_failure(error: db::Error) -> crate::Error {
    Failure::operation(error.to_string())
}
