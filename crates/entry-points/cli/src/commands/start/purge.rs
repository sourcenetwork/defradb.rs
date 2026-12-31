//! `POST /purge` under `defradb start`: Go's `PurgeAndRestart`.
//!
//! The request records the purge and asks the node to shut down; `run`
//! returns [`RunOutcome::Purged`] only when the Vera node stopped and the
//! database closed; `execute` wipes the store off the data path and starts
//! the node again on the same address. `proofs/tla/StorePurge.tla` models the
//! order, `proofs/lean/StorePurge.lean` the removal set [`wipe_target`] builds.

use std::sync::atomic::{AtomicBool, Ordering};

use nuclei::sync::mpsc;

use super::node::Node;
use crate::config::{Config, DatastoreType};
use crate::error::{Error, Result};

/// How a run of the node ended.
#[derive(Debug)]
pub enum RunOutcome {
    /// A signal or a crashed server stopped it.
    Stopped,
    /// A purge stopped it cleanly: wipe this, then start it again.
    Purged(Box<storage::WipeTarget>),
}

/// How a run ends once its teardown is over: a teardown failure ends
/// `defradb start` with that error, wiping nothing when a purge asked for the
/// stop (the CliChecksVeraStop and CliChecksClose guards of
/// `proofs/tla/StorePurge.tla`).
pub(super) fn outcome(
    purge_requested: bool,
    teardown_failure: Option<String>,
    target: &storage::WipeTarget,
) -> Result<RunOutcome> {
    match (purge_requested, teardown_failure) {
        (false, Some(reason)) => Err(Error::Shutdown(reason)),
        (false, None) => Ok(RunOutcome::Stopped),
        (true, Some(reason)) => Err(Error::PurgeTeardown(reason)),
        (true, None) => Ok(RunOutcome::Purged(Box::new(target.clone()))),
    }
}

/// Closes the database as the run ends: the store is compacted as it closes,
/// unless a purge is about to wipe it.
pub(super) async fn close_database(database: &db::DB, purge_requested: bool) -> db::Result<()> {
    if purge_requested {
        database.close_without_compaction().await
    } else {
        database.close().await
    }
}

/// Records the first purge and asks the node to shut down.
pub(super) struct CliPurge {
    requested: AtomicBool,
    shutdown: mpsc::Sender<()>,
    development: bool,
}

impl CliPurge {
    pub(super) fn new(shutdown: mpsc::Sender<()>, development: bool) -> Self {
        Self {
            requested: AtomicBool::new(false),
            shutdown,
            development,
        }
    }

    pub(super) fn requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }
}

impl defra_http::PurgeOperations for CliPurge {
    fn request_purge(&self) -> std::result::Result<(), defra_http::PurgeRefusal> {
        if !self.requested.swap(true, Ordering::SeqCst) {
            // A full channel already holds a shutdown, which this one joins.
            let _ = self.shutdown.try_send(());
        }
        Ok(())
    }

    fn development(&self) -> bool {
        self.development
    }
}

/// What a purge wipes: the store on disk (none in memory), the embedded Vera
/// node's chain and journal whatever the store, and never the keyring files.
/// The keyring path is kept only when the backend the node opens stores its
/// keys there (file, systemd-creds): a system keyring or a disabled one leaves
/// the path unused, so it does not stop the node starting.
pub(super) fn wipe_target(config: &Config) -> Result<storage::WipeTarget> {
    let store = match config.datastore.store {
        DatastoreType::Memory => None,
        DatastoreType::Regolith => Some((
            config.data_path(),
            Node::encryption_options(config, super::node::regolith_options(config)?, false)?,
        )),
    };
    let mut owned_dirs = match config.acp.document_type {
        #[cfg(feature = "embedded-vera")]
        crate::config::AcpDocumentType::VeraEmbedded => {
            vec![
                config.rootdir.join("vera"),
                config.rootdir.join("vera-worker"),
            ]
        }
        _ => Vec::new(),
    };
    if matches!(config.datastore.store, DatastoreType::Regolith) {
        owned_dirs.push(db::compiled_queries::cache_dir_in(&config.data_path()));
    }
    let target = storage::WipeTarget {
        store,
        owned_dirs,
        kept: crate::commands::keyring_on_disk(config)
            .into_iter()
            .collect(),
    };
    storage::check_wipe(&target)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The compactions a database with something to compact makes as it
    /// closes for `purge_requested`.
    fn compactions_of_a_close(purge_requested: bool) -> storage::CompactionCounts {
        use storage::corekv::{Store, Writer};
        let dir = tempfile::tempdir().unwrap();
        let store = storage::RegolithStore::open(dir.path()).unwrap();
        let watch = store.compaction_watch();
        let database = db::DB::with_options(store, db::DbOptions::default()).unwrap();
        workers::block_on(async {
            let mut txn = database.store().new_txn(false).await.unwrap();
            txn.set(b"key", b"value").await.unwrap();
            txn.commit().await.unwrap();
            close_database(&database, purge_requested).await.unwrap();
        })
        .unwrap();
        watch.counts()
    }

    #[test]
    fn a_purge_closes_the_database_without_compacting_it_and_a_stop_compacts() {
        let stopped = compactions_of_a_close(false);
        assert_eq!((stopped.started, stopped.completed), (1, 1));
        assert_eq!(compactions_of_a_close(true).started, 0);
    }

    fn target() -> storage::WipeTarget {
        storage::WipeTarget {
            store: None,
            owned_dirs: vec!["/rootdir/vera".into()],
            kept: Vec::new(),
        }
    }

    #[test]
    fn a_failed_teardown_ends_the_purge_with_its_error_and_nothing_to_wipe() {
        for reason in [
            "the embedded Vera node did not stop: deadline",
            "the database did not close: busy",
        ] {
            match outcome(true, Some(reason.into()), &target()) {
                Err(Error::PurgeTeardown(got)) => assert_eq!(got, reason),
                other => panic!("a failed teardown must end the run, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_clean_teardown_hands_over_the_target_and_a_stop_hands_over_none() {
        assert!(matches!(
            outcome(true, None, &target()),
            Ok(RunOutcome::Purged(got)) if got.owned_dirs == target().owned_dirs
        ));
        assert!(matches!(
            outcome(false, None, &target()),
            Ok(RunOutcome::Stopped)
        ));
    }

    #[test]
    fn a_failed_teardown_ends_a_signal_stop_with_its_error() {
        match outcome(
            false,
            Some("the compiled queries did not close: busy".into()),
            &target(),
        ) {
            Err(Error::Shutdown(got)) => {
                assert_eq!(got, "the compiled queries did not close: busy")
            }
            other => panic!("a failed teardown must end the run, got {other:?}"),
        }
    }

    fn config(keyring_path: &str) -> Config {
        let mut config = Config {
            rootdir: "/rootdir".into(),
            ..Default::default()
        };
        config.datastore.store = DatastoreType::Memory;
        config.keyring.path = keyring_path.into();
        config
    }

    #[test]
    fn the_keyring_path_is_kept_only_while_the_keyring_is_on_disk() {
        let mut config = config("vera/keys");
        assert_eq!(
            wipe_target(&config).unwrap().kept,
            vec![std::path::PathBuf::from("/rootdir/vera/keys")]
        );
        config.keyring.disabled = true;
        assert!(wipe_target(&config).unwrap().kept.is_empty());
    }

    #[cfg(feature = "embedded-vera")]
    #[test]
    fn an_unused_keyring_path_in_the_vera_state_does_not_stop_the_node() {
        use crate::config::{AcpDocumentType, KeyringBackend};

        let mut config = config("vera/keys");
        config.acp.document_type = AcpDocumentType::VeraEmbedded;
        assert!(
            wipe_target(&config).is_err(),
            "a file keyring there is refused"
        );
        #[cfg(not(target_os = "linux"))]
        {
            config.keyring.backend = KeyringBackend::System;
            assert!(wipe_target(&config).unwrap().kept.is_empty());
        }
        config.keyring.backend = KeyringBackend::File;
        config.keyring.disabled = true;
        assert!(wipe_target(&config).unwrap().kept.is_empty());
    }
}
