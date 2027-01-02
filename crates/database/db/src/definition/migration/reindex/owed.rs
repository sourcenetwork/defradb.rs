//! The reindex a committed schema change or off-version merge owes its collection.
//!
//! Registering a migration, or switching a collection's active version, commits
//! first; rebuilding the collection's secondary indexes over the documents the
//! change migrates follows. That rebuild can fail (a lens that cannot run yet, a
//! storage error), and the change stands regardless. So the committing
//! transaction records the reindex it owes the collection, and only the rebuild
//! page that finishes clears the record, in its own transaction. The follow-up
//! after the commit settles it; one that fails is reported and stays owed,
//! settled again on maintenance sweeps, after schema changes and at open, from
//! the last page that committed. A crash between the commit and the rebuild
//! loses nothing. Off-version merges queue settlement on the maintenance task
//! through their commit callbacks, without waiting for the rebuild.
//!
//! Each record carries a random token, and a settle clears only the record it
//! read: a reindex owed by a later change is never cleared by a rebuild that
//! ran before it.
//!
//! While a record stands, none of the collection's indexes answers queries
//! ([`owed_status`], read wherever index statuses are), so a query plans a
//! scan instead of reading entries that may describe documents at an older
//! version or be half rebuilt. A unique index the last rebuild could not fill
//! takes no writes either, until a rebuild tries it again from the start
//! (`proofs/tla/ReindexFailureListing.tla`). Writing or clearing a record
//! republishes the cached collection when the transaction commits, in commit
//! order.

use std::sync::Arc;

use datastore::NamespaceView;
use serde::{Deserialize, Serialize};
use storage::corekv::{IterOptions, OnCommit};
use storage::keys::systemstore::REINDEX_OWED_PREFIX as OWED_PREFIX;

use crate::collection::epoch::EpochedCollections;
use crate::error::{Error, Result};
use crate::DB;

#[derive(Serialize, Deserialize)]
pub(super) struct OwedReindex {
    pub(super) token: u64,
    /// The destination version of the migration that owes the reindex: the
    /// rebuild is needed only while the active version's history contains it.
    /// `None` after a version switch, which always needs it.
    migration_destination: Option<String>,
    /// The IDs of the indexes to rebuild; `None` for every index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) indexes: Option<Vec<u32>>,
    /// Whether every page of this reindex writes transformed values back, as
    /// a rebuild asked for directly does; a schema change's settlement does
    /// not. A page that resumes the reindex walks the way it was recorded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) persists_migrations: bool,
    /// Why the last rebuild of this reindex stopped, when a migration gave
    /// two documents one value of a unique index. Writers stop maintaining
    /// that index while it stands. A reindex owed again starts without one,
    /// and a rebuild that tries it again removes it on its first page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure: Option<OwedFailure>,
}

impl OwedReindex {
    pub(super) fn failed(&self) -> bool {
        self.failure.is_some()
    }

    /// A failure already cleared progress. Keep the failure visible to
    /// writers, but fence off settlement of the old, conditional obligation.
    pub(super) fn include_format_rebuild(&mut self, indexes: &[u32]) {
        self.indexes = super::union(self.indexes.take(), Some(indexes));
        self.migration_destination = None;
        self.persists_migrations = true;
        self.token = rand::random();
    }
}

/// The unique index a stopped rebuild could not fill, and why.
#[derive(Serialize, Deserialize)]
struct OwedFailure {
    index: u32,
    reason: String,
}

fn owed_key(collection_id: &str) -> Vec<u8> {
    [OWED_PREFIX, collection_id.as_bytes()].concat()
}

pub(super) async fn read_owed(
    systemstore: &NamespaceView,
    collection_id: &str,
) -> Result<Option<OwedReindex>> {
    systemstore
        .get(&owed_key(collection_id))
        .await
        .map_err(Error::from)?
        .map(|bytes| {
            serde_json::from_slice(&bytes)
                .map_err(|error| Error::Other(format!("invalid owed reindex record: {error}")))
        })
        .transpose()
}

/// Whether a schema change owes `collection_id` a reindex that has not
/// settled, in which case none of its indexes answers queries.
pub(crate) async fn reindex_owed(systemstore: &NamespaceView, collection_id: &str) -> Result<bool> {
    systemstore
        .has(&owed_key(collection_id))
        .await
        .map_err(Error::from)
}

/// The reindex owed to `collection_id` as index statuses see it: `None` when
/// nothing is owed, otherwise the unique index its last rebuild could not
/// fill, if one. The read is validated, so a writer that decided which
/// indexes to maintain on it conflicts with a change to the record.
pub(crate) async fn owed_status(
    systemstore: &NamespaceView,
    collection_id: &str,
) -> Result<Option<Option<u32>>> {
    Ok(read_owed(systemstore, collection_id)
        .await?
        .map(|owed| owed.failure.map(|failure| failure.index)))
}

/// The unique index the last rebuild of the reindex owed to `collection_id`
/// could not fill, and why. It is shown and never decided on, so the read is
/// not validated.
pub(crate) async fn owed_failure(
    systemstore: &NamespaceView,
    collection_id: &str,
) -> Result<Option<(u32, String)>> {
    let Some(bytes) = systemstore.get_parts(&owed_key(collection_id), &[]).await? else {
        return Ok(None);
    };
    let owed: OwedReindex = serde_json::from_slice(&bytes)
        .map_err(|error| Error::Other(format!("invalid owed reindex record: {error}")))?;
    Ok(owed.failure.map(|failure| (failure.index, failure.reason)))
}

/// Whether a reindex is owed to `collection_id` that rebuilds index
/// `index_id`: one of every index, or one that names it, and not one a unique
/// index stopped. A stopped one rebuilds nothing until it is tried again, and
/// the page that tries it removes the failure before it clears a key
/// (`proofs/tla/DiskAnnMergeReport.tla`).
pub(crate) async fn reindex_rebuilds(
    systemstore: &NamespaceView,
    collection_id: &str,
    index_id: u32,
) -> Result<bool> {
    Ok(read_owed(systemstore, collection_id)
        .await?
        .is_some_and(|owed| {
            !owed.failed() && super::covers(owed.indexes.as_deref(), Some(&[index_id]))
        }))
}

/// Records, in the transaction of `systemstore`, on the reindex owed to
/// `collection_id` under `token`, that its rebuild stopped at unique index
/// `index` for `reason`. A reindex owed again since keeps no record of it.
/// The rebuild's progress goes: writers stop maintaining `index`, so a
/// rebuild that tries it again clears every index first instead of resuming
/// past documents written since.
pub(super) async fn record_failure(
    systemstore: &NamespaceView,
    collections: &Arc<EpochedCollections>,
    collection_id: &str,
    token: u64,
    index: u32,
    reason: String,
) -> Result<()> {
    let Some(mut owed) = owed_under(systemstore, collection_id, token).await? else {
        return Ok(());
    };
    owed.failure = Some(OwedFailure { index, reason });
    super::progress::clear(systemstore, collection_id).await?;
    write_owed(systemstore, collections, collection_id, &owed).await
}

/// Removes, in the transaction of the first page of a rebuild that tries
/// `owed` again, the failure its last rebuild met, so writers maintain the
/// failed index again while this rebuild walks. A record without one is left
/// as it is.
pub(super) async fn retry_failed(
    systemstore: &NamespaceView,
    collections: &Arc<EpochedCollections>,
    collection_id: &str,
    mut owed: OwedReindex,
) -> Result<()> {
    if owed.failure.take().is_some() {
        write_owed(systemstore, collections, collection_id, &owed).await?;
    }
    Ok(())
}

/// Records, in the transaction of `systemstore`, the reindex a schema change
/// owes `collection_id`.
pub(crate) async fn owe_reindex(
    systemstore: &NamespaceView,
    collections: &Arc<EpochedCollections>,
    collection_id: &str,
    migration_destination: Option<&str>,
) -> Result<()> {
    write_owed(
        systemstore,
        collections,
        collection_id,
        &OwedReindex {
            token: rand::random(),
            migration_destination: migration_destination.map(str::to_owned),
            indexes: None,
            persists_migrations: false,
            failure: None,
        },
    )
    .await
}

/// Records, in the transaction of `systemstore`, a reindex of `indexes`
/// (every index `collection_id` has, for `None`), owed under `token` by the
/// rebuild that writes it, which writes transformed values back when
/// `persists_migrations` holds.
pub(super) async fn owe_full_reindex(
    systemstore: &NamespaceView,
    collections: &Arc<EpochedCollections>,
    collection_id: &str,
    token: u64,
    indexes: Option<Vec<u32>>,
    persists_migrations: bool,
) -> Result<()> {
    write_owed(
        systemstore,
        collections,
        collection_id,
        &OwedReindex {
            token,
            migration_destination: None,
            indexes,
            persists_migrations,
            failure: None,
        },
    )
    .await
}

pub(super) async fn write_owed(
    systemstore: &NamespaceView,
    collections: &Arc<EpochedCollections>,
    collection_id: &str,
    owed: &OwedReindex,
) -> Result<()> {
    let bytes = serde_json::to_vec(owed)
        .map_err(|error| Error::Other(format!("failed to encode an owed reindex: {error}")))?;
    systemstore.set(&owed_key(collection_id), &bytes).await?;
    let failed = owed.failure.as_ref().map(|failure| failure.index);
    publish_reindex_owed(systemstore, collections, collection_id, true, failed).await
}

/// The reindex owed to `collection_id` if it is still the one with `token`.
/// The read is validated, so a later change that owes the collection again
/// aborts a transaction that relied on it.
pub(super) async fn owed_under(
    systemstore: &NamespaceView,
    collection_id: &str,
    token: u64,
) -> Result<Option<OwedReindex>> {
    Ok(read_owed(systemstore, collection_id)
        .await?
        .filter(|owed| owed.token == token))
}

/// Whether the reindex owed to `collection_id` is still the one with `token`.
pub(super) async fn owes(
    systemstore: &NamespaceView,
    collection_id: &str,
    token: u64,
) -> Result<bool> {
    Ok(owed_under(systemstore, collection_id, token)
        .await?
        .is_some())
}

/// Clears, in the transaction of `systemstore`, the reindex owed to
/// `collection_id` if its record is still the one with `token`. The read is
/// validated, so a later change that owes the collection again aborts the
/// clearing transaction.
pub(super) async fn clear_owed_reindex(
    systemstore: &NamespaceView,
    collections: &Arc<EpochedCollections>,
    collection_id: &str,
    token: u64,
) -> Result<()> {
    if owes(systemstore, collection_id, token).await? {
        systemstore
            .delete(&owed_key(collection_id))
            .await
            .map_err(Error::from)?;
        super::progress::clear(systemstore, collection_id).await?;
        publish_reindex_owed(systemstore, collections, collection_id, false, None).await?;
    }
    Ok(())
}

/// Once the transaction of `systemstore` commits, the cached collection
/// `collection_id` answers queries from its indexes again, or stops, and its
/// writers maintain every index but `failed`.
async fn publish_reindex_owed(
    systemstore: &NamespaceView,
    collections: &Arc<EpochedCollections>,
    collection_id: &str,
    owed: bool,
    failed: Option<u32>,
) -> Result<()> {
    let collections = Arc::clone(collections);
    let collection_id = collection_id.to_owned();
    systemstore
        .on_commit(OnCommit::OrderedAndWait(Box::new(move || {
            collections.rcu(|cache| {
                let mut cache = cache.clone();
                cache.update(&collection_id, |collection| {
                    collection.with_reindex_owed(owed, failed)
                });
                cache
            });
        })))
        .await
        .map_err(Error::from)
}

/// What one settle pass did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReindexReport {
    /// Owed reindexes that ran, or turned out not to be needed, and were cleared.
    pub settled: usize,
    /// Owed reindexes whose rebuild failed; they stay owed.
    pub failed: usize,
}

impl DB {
    /// The IDs of the collections owed a reindex.
    pub async fn owed_reindexes(&self) -> Result<Vec<String>> {
        self.owed_reindexes_after_commit(None).await
    }

    async fn owed_reindexes_after_commit(
        &self,
        commit: Option<&crate::txn::fence::CommitToken>,
    ) -> Result<Vec<String>> {
        let txn = match commit {
            Some(token) => self.new_txn_after_commit(true, token).await?,
            None => self.new_txn(true).await?,
        };
        let mut collection_ids = Vec::new();
        {
            let systemstore = txn.systemstore()?;
            let mut iter = systemstore
                .iterator(
                    IterOptions::new()
                        .with_prefix(OWED_PREFIX.to_vec())
                        .with_keys_only(true),
                )
                .await
                .map_err(Error::from)?;
            while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
                if let Some(id) = pair.key.strip_prefix(OWED_PREFIX) {
                    collection_ids.push(String::from_utf8_lossy(id).into_owned());
                }
            }
            iter.close().await.map_err(Error::Storage)?;
        }
        txn.discard()?;
        Ok(collection_ids)
    }

    /// Waits for any in-flight settlement on each owed collection, then
    /// attempts its current debt once. Failures stay owed and are reported;
    /// a newer token that supersedes an attempt is handed to maintenance.
    pub async fn settle_owed_reindexes(&self) -> Result<ReindexReport> {
        self.settle_owed_reindexes_with(None).await
    }

    async fn settle_owed_reindexes_with(
        &self,
        commit: Option<&crate::txn::fence::CommitToken>,
    ) -> Result<ReindexReport> {
        let mut report = ReindexReport::default();
        for collection_id in self.owed_reindexes_after_commit(commit).await? {
            // Post-commit work never waits for another settlement: its owner
            // may be waiting in a begin for this commit to land, which it
            // cannot while its post-commit work waits. The owner re-reads the
            // debt when it releases.
            match self
                .settle_owed_reindex(&collection_id, commit.is_none(), commit)
                .await
            {
                Ok(true) => report.settled += 1,
                Ok(false) => {}
                Err(error) => {
                    report.failed += 1;
                    tracing::warn!(
                        %collection_id,
                        %error,
                        "An owed reindex failed; maintenance, schema changes and open retry it"
                    );
                }
            }
        }
        Ok(report)
    }

    /// The follow-up of a committed schema change: settle what is owed. The
    /// change stands whatever happens here; a failure is reported and stays owed.
    pub(crate) async fn settle_owed_reindexes_after_commit(&self) {
        self.settle_owed_reindexes_with_commit(None).await;
    }

    /// Settles owed reindexes from a commit's post-commit work. Transactions
    /// this opens wait only for landing commits that are not durable yet.
    pub(crate) async fn settle_owed_reindexes_with_commit(
        &self,
        token: Option<&crate::txn::fence::CommitToken>,
    ) {
        if let Err(error) = self.settle_owed_reindexes_with(token).await {
            tracing::warn!(
                %error,
                "Owed reindexes could not be read; maintenance, schema changes and open retry them"
            );
        }
    }

    /// Runs one settlement turn. Maintenance never waits behind a schema
    /// caller. An owner releases before re-reading debt: a request maintenance
    /// took while the owner was busy is then either satisfied or re-queued.
    /// From a commit's post-commit work, the transactions this opens wait for
    /// every landing commit except `commit`'s own.
    pub(super) async fn settle_owed_reindex(
        &self,
        collection_id: &str,
        wait_for_owner: bool,
        commit: Option<&crate::txn::fence::CommitToken>,
    ) -> Result<bool> {
        let ownership = self.reindex_settlements.for_collection(collection_id);
        let Some(owner) = (if wait_for_owner {
            Some(ownership.acquire(1).await)
        } else {
            ownership.try_acquire(1)
        }) else {
            return Ok(false);
        };
        self.settle_owed_reindex_once(collection_id, commit).await?;
        drop(owner);
        let txn = match commit {
            Some(token) => self.new_txn_after_commit(true, token).await?,
            None => self.new_txn(true).await?,
        };
        let remains = reindex_owed(&txn.systemstore()?, collection_id).await?;
        txn.discard()?;
        if remains {
            self.owed.requests.request_reindex(collection_id.to_owned());
        }
        Ok(!remains)
    }

    async fn settle_owed_reindex_once(
        &self,
        collection_id: &str,
        commit: Option<&crate::txn::fence::CommitToken>,
    ) -> Result<()> {
        let txn = match commit {
            Some(token) => self.new_txn_after_commit(true, token).await?,
            None => self.new_txn(true).await?,
        };
        let owed = read_owed(&txn.systemstore()?, collection_id).await?;
        txn.discard()?;
        let Some(owed) = owed else {
            return Ok(());
        };
        let rebuild = match self.find_collection_by_id(collection_id)? {
            Some(collection) => self
                .reindex_needed(&collection, owed.migration_destination.as_deref(), commit)
                .await?
                .then(|| collection.name().to_string()),
            None => None,
        };
        match rebuild {
            Some(name) => self.rebuild_settling(&name, owed.token).await,
            None => {
                let txn = match commit {
                    Some(token) => self.new_txn_after_commit(false, token).await?,
                    None => self.new_txn(false).await?,
                };
                clear_owed_reindex(
                    &txn.systemstore()?,
                    &self.collections,
                    collection_id,
                    owed.token,
                )
                .await?;
                txn.commit().await
            }
        }
    }
}
