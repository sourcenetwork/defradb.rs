//! Refusing a store folder another engine wrote, before regolith touches it.
//!
//! A root directory Go DefraDB created keeps a Badger datastore where this
//! node keeps its regolith store. regolith reads Badger's `MANIFEST` as its
//! own and fails on its first bytes, after it has already made folders of its
//! own beside Badger's files. Looking first answers with what the folder
//! holds and changes nothing in it.

use std::io::Read;
use std::path::Path;

use crate::corekv::{Error, IoFailure, Result};

/// The first bytes of every Badger `MANIFEST` (badger's `magicText`).
const BADGER_MANIFEST_MAGIC: &[u8; 4] = b"Bdgr";

/// The file Badger keeps its data keys in, written at every open; regolith
/// never names a file so.
const BADGER_KEY_REGISTRY: &str = "KEYREGISTRY";

/// Check both foreign layouts before the engine can create or stamp files.
pub(super) fn refuse_foreign(path: &Path) -> Result<()> {
    refuse_badger(path)?;
    if numbered_manifest(path)? {
        return Err(Error::Backend(format!(
            "the data directory '{}' holds a numbered-manifest store; migrate its data or choose a separate empty directory",
            path.display()
        )));
    }
    Ok(())
}

fn numbered_manifest(path: &Path) -> Result<bool> {
    let current = path.join("CURRENT");
    let file = match std::fs::File::open(&current) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io(error, &current)),
    };
    // Only one local file name is meaningful. Read one byte beyond the
    // component limit and line ending so a longer pointer cannot match.
    let mut bytes = Vec::new();
    file.take(258)
        .read_to_end(&mut bytes)
        .map_err(|error| io(error, &current))?;
    let Ok(line) = std::str::from_utf8(&bytes) else {
        return Ok(false);
    };
    let name = line
        .strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line);
    let Some(number) = name.strip_prefix("MANIFEST-") else {
        return Ok(false);
    };
    if name.len() > 255 || number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(false);
    }
    let manifest = path.join(name);
    match std::fs::metadata(&manifest) {
        Ok(info) => Ok(info.is_file()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io(error, &manifest)),
    }
}

/// Fails with [`Error::GoBadgerStore`] when `path` holds a Badger datastore.
/// A missing folder, or one with neither Badger file, passes.
fn refuse_badger(path: &Path) -> Result<()> {
    if path.join(BADGER_KEY_REGISTRY).is_file() || manifest_is_badger(path)? {
        return Err(Error::GoBadgerStore(path.display().to_string()));
    }
    Ok(())
}

fn manifest_is_badger(path: &Path) -> Result<bool> {
    let manifest = path.join("MANIFEST");
    let mut file = match std::fs::File::open(&manifest) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io(error, &manifest)),
    };
    let mut head = [0u8; BADGER_MANIFEST_MAGIC.len()];
    match file.read_exact(&mut head) {
        Ok(()) => Ok(&head == BADGER_MANIFEST_MAGIC),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(io(error, &manifest)),
    }
}

fn io(error: std::io::Error, file: &Path) -> Error {
    Error::Io(IoFailure::from(error).with_context(format!("failed to read '{}'", file.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.node_options.numbered_manifest")]
    fn numbered_manifest_directory_is_left_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let files: [(&str, &[u8]); 3] = [
            ("CURRENT", b"MANIFEST-000001\n"),
            ("MANIFEST-000001", b"existing store"),
            ("LOCK", b""),
        ];
        for (name, bytes) in files {
            std::fs::write(path.join(name), bytes).unwrap();
        }
        let pool =
            workers::Pool::start(crate::with_worker_io(workers::Config::unplaced(1))).unwrap();
        let expected = Error::Backend(format!(
            "the data directory '{}' holds a numbered-manifest store; migrate its data or choose a separate empty directory",
            path.display()
        ));
        for options in [
            crate::RegolithStoreOptions::default(),
            crate::RegolithStoreOptions::default().placed_on(&pool),
        ] {
            assert_eq!(
                crate::RegolithStore::open_with_options(path, options.clone())
                    .err()
                    .as_ref(),
                Some(&expected)
            );
            assert_eq!(
                super::super::RegolithTxn::open_read_only(path, options)
                    .err()
                    .as_ref(),
                Some(&expected)
            );
            assert_eq!(std::fs::read_dir(path).unwrap().count(), files.len());
            for (name, bytes) in files {
                assert_eq!(std::fs::read(path.join(name)).unwrap(), bytes);
            }
        }
        pool.shutdown_blocking().unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.node_options.numbered_manifest")]
    fn a_lock_or_incomplete_pointer_does_not_identify_a_foreign_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        std::fs::write(path.join("LOCK"), []).unwrap();
        refuse_foreign(path).unwrap();
        std::fs::write(path.join("MANIFEST-other"), b"unrelated").unwrap();
        for pointer in ["MANIFEST-000002\n", "MANIFEST-other\n", "MANIFEST-\n"] {
            std::fs::write(path.join("CURRENT"), pointer).unwrap();
            refuse_foreign(path).unwrap();
        }
        let fresh = path.join("fresh");
        drop(crate::RegolithStore::open(&fresh).unwrap());
        drop(crate::RegolithStore::open(&fresh).unwrap());
    }

    /// The header Badger v4 writes at the top of a new `MANIFEST`: its magic
    /// text and format version 8, big-endian.
    const BADGER_V4_HEADER: [u8; 8] = *b"Bdgr\0\0\0\x08";

    #[test]
    fn a_badger_manifest_is_refused_and_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("MANIFEST"), BADGER_V4_HEADER).unwrap();
        let error = refuse_badger(dir.path()).unwrap_err();
        assert_eq!(
            error,
            Error::GoBadgerStore(dir.path().display().to_string())
        );
        let entries: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn opening_a_badger_folder_fails_before_regolith_writes_there() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("MANIFEST"), BADGER_V4_HEADER).unwrap();
        let refused = Error::GoBadgerStore(dir.path().display().to_string());
        assert_eq!(
            crate::RegolithStore::open(dir.path()).err(),
            Some(refused.clone())
        );
        let options = crate::RegolithStoreOptions::default();
        assert_eq!(
            super::super::RegolithTxn::open_read_only(dir.path(), options).err(),
            Some(refused.clone())
        );
        // A placed store wraps its files environment in the pool's, which
        // must not hide the refusal from either open.
        let pool =
            workers::Pool::start(crate::with_worker_io(workers::Config::unplaced(1))).unwrap();
        assert_eq!(
            crate::RegolithStore::open_with_options(
                dir.path(),
                crate::RegolithStoreOptions::default().placed_on(&pool),
            )
            .err(),
            Some(refused.clone())
        );
        assert_eq!(
            super::super::RegolithTxn::open_read_only(
                dir.path(),
                crate::RegolithStoreOptions::default().placed_on(&pool),
            )
            .err(),
            Some(refused)
        );
        pool.shutdown_blocking().unwrap();
        let entries: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn a_badger_key_registry_alone_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(BADGER_KEY_REGISTRY), [0u8; 96]).unwrap();
        assert!(matches!(
            refuse_badger(dir.path()),
            Err(Error::GoBadgerStore(_))
        ));
    }

    #[test]
    fn an_unreadable_manifest_fails_with_its_read_error_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        // A directory where the file should be: opening it succeeds, reading
        // it fails with something other than a short read.
        std::fs::create_dir(dir.path().join("MANIFEST")).unwrap();
        let error = refuse_badger(dir.path()).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("failed to read '") && message.contains("MANIFEST"),
            "{message}"
        );
        assert!(!matches!(error, Error::GoBadgerStore(_)), "{message}");
        let entries: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn the_magic_matches_the_lean_model() {
        let model = include_str!("../../../../../../proofs/lean/ForeignStoreRefusal.lean");
        let line = model
            .lines()
            .find(|line| line.starts_with("def badgerMagic"))
            .expect("the model defines badgerMagic");
        let modeled: Vec<u8> = line
            .split('\'')
            .skip(1)
            .step_by(2)
            .flat_map(|c| c.bytes())
            .collect();
        assert_eq!(modeled, BADGER_MANIFEST_MAGIC);
    }

    #[test]
    fn a_missing_empty_or_regolith_folder_passes() {
        let dir = tempfile::tempdir().unwrap();
        refuse_badger(&dir.path().join("absent")).unwrap();
        refuse_badger(dir.path()).unwrap();
        std::fs::write(dir.path().join("MANIFEST"), b"Bd").unwrap();
        refuse_badger(dir.path()).unwrap();
        let store = crate::RegolithStore::open(dir.path().join("regolith")).unwrap();
        drop(store);
        refuse_badger(&dir.path().join("regolith")).unwrap();
    }
}
