//! The block backup files a test writes and reads back by name, kept in one
//! directory for the whole test, and what each holds as a test reads it.

use std::path::PathBuf;
use std::sync::Arc;

use regolith::sync::OnceCell;
use serde_json::{json, Value};
use tempfile::TempDir;

use crate::scenario::Failure;
use crate::test_case::State;

/// The name a backup is kept under when the action names none.
pub(crate) const DEFAULT_BACKUP: &str = "backup.car";

/// The test's backup files. Shared by every clone of the state.
#[derive(Clone, Default)]
pub struct BackupFiles(Arc<OnceCell<TempDir>>);

impl BackupFiles {
    /// A key file the test hands a backup command, kept beside the backups:
    /// `name`'s text, with the trailing newline a passphrase file has.
    ///
    /// Each call's file has a name of its own: two actions that write a key
    /// under the same name, one after the other, must not read each other's,
    /// and a scenario reads them in any order (`defra.backup.car.encrypt`).
    pub fn key(&self, name: &str, text: &str) -> crate::Result<PathBuf> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let ordinal = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = match name.rsplit_once('.') {
            Some((stem, extension)) => format!("{stem}-{ordinal}.{extension}"),
            None => format!("{name}-{ordinal}"),
        };
        let path = self.path(&name, false)?;
        std::fs::write(&path, format!("{text}\n")).map_err(|e| {
            Failure::operation(format!(
                "could not write the key file {}: {e}",
                path.display()
            ))
        })?;
        Ok(path)
    }

    /// Where the backup `name` is kept (`backup.car` for an empty name),
    /// under a directory that does not exist when `missing` is set.
    pub fn path(&self, name: &str, missing: bool) -> crate::Result<PathBuf> {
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

/// The signer `defradb backup inspect` names, the trailer's seal
/// (`defra.backup.car.seal.verify`): the DID, or `None` for `sealed by: none`.
pub(crate) fn signer(inspection: &str) -> Option<String> {
    inspection
        .lines()
        .find_map(|line| line.strip_prefix("sealed by: "))
        .filter(|did| *did != "none")
        .map(str::to_owned)
}

/// What `defradb backup inspect` prints for the backup at `path`, read with
/// `identities`: its plaintext, decrypted when it is encrypted
/// (`defra.backup.car.encrypt`), inspected as the command inspects it.
pub(crate) fn inspect_printed(
    path: &std::path::Path,
    identities: Option<db::backup::Identities>,
) -> crate::Result<String> {
    let bytes = plain(path, identities, false)?;
    let mut inspector = db::backup::Inspector::new().map_err(backup_failure)?;
    inspector.feed(&bytes).map_err(backup_failure)?;
    Ok(inspector.finish().map_err(backup_failure)?.to_string())
}

/// What the backup at `path` holds, read with `identities`: its plaintext,
/// decrypted when it is encrypted (`defra.backup.car.encrypt`).
pub(crate) fn inspect_file_with(
    path: &std::path::Path,
    identities: Option<db::backup::Identities>,
) -> crate::Result<Value> {
    summary(&inspect_printed(path, identities)?)
}

pub(crate) fn backup_failure(error: db::Error) -> crate::Error {
    Failure::operation(error.to_string())
}

/// The identities the action's `identity` and `passphrase` name, written as
/// key files beside the backups and loaded before a file is read
/// (`defra.backup.car.encrypt`).
pub(crate) fn identities(
    state: &State,
    identity: Option<&str>,
    passphrase: Option<&str>,
) -> crate::Result<Option<db::backup::Identities>> {
    let identity = identity
        .map(|text| state.backups.key("identity.txt", text))
        .transpose()?;
    // An identity wins over a passphrase, as `identities_for_with` does, so
    // the passphrase file is written and parsed only when no identity is given.
    let passphrase = match identity {
        Some(_) => None,
        None => {
            let passphrase = passphrase
                .map(|text| state.backups.key("passphrase.txt", text))
                .transpose()?;
            db::backup::passphrase(passphrase.as_deref()).map_err(backup_failure)?
        }
    };
    db::backup::Identities::load(identity.as_deref(), passphrase).map_err(backup_failure)
}

/// The plaintext of the backup at `path`, as `identities` say it is read: the
/// file as it is, or its age plaintext (`defra.backup.car.encrypt`).
pub(crate) fn plain(
    path: &std::path::Path,
    identities: Option<db::backup::Identities>,
    chain: bool,
) -> crate::Result<Vec<u8>> {
    let head =
        std::fs::read(path).map_err(|e| Failure::operation(format!("failed to open file: {e}")))?;
    let head = &head[..head.len().min(db::backup::AGE_MAGIC.len())];
    // A chain may mix encryption (`defra.backup.car.encrypt`), so a file read
    // as one of its members is not refused for a key it does not need.
    let reading = match chain {
        true => db::backup::choose_chain(head, identities),
        false => db::backup::choose(head, identities),
    };
    match reading.map_err(backup_failure)? {
        db::backup::Reading::Plaintext => {
            std::fs::read(path).map_err(|e| Failure::operation(format!("failed to open file: {e}")))
        }
        db::backup::Reading::Encrypted(identities) => {
            let bytes = std::fs::read(path)
                .map_err(|e| Failure::operation(format!("failed to open file: {e}")))?;
            db::backup::decrypt_all(&identities, &bytes).map_err(backup_failure)
        }
    }
}
