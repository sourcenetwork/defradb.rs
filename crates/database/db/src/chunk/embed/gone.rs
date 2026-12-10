//! What deleted chunk collections still owe, dropped by the next pass
//! (`proofs/tla/ChunkNotesGone.tla`). A delete can't drop it itself: a note of
//! its own transaction has no position to drop before the commit.

use datastore::{BasicTxn, NamespaceView};
use rapidhash::RapidHashSet;
use schema::CollectionVersion;
use storage::corekv::{IterOptions, Store};
use storage::keys::{
    chunk_embed_log, chunk_embed_log_end, chunk_embed_log_owner, chunk_embed_logs, CollectionKey,
};

use super::error::{Error, Result};
use crate::database::DB;
use crate::owed::{position, Requests, Worked};

/// The notes of one deleted collection that a page drops.
pub(crate) struct Plan {
    short_id: u32,
    first: u64,
    through: u64,
    full: bool,
}

/// Asks the next pass for what the collection deleted in `txn` owes.
pub(crate) fn ask_on_commit<S>(
    txn: &crate::txn::DbTxn<S>,
    requests: &Requests,
) -> crate::error::Result<()>
where
    S: Store,
{
    let requests = requests.clone();
    txn.on_commit(storage::corekv::OnCommit::Sync(Box::new(move || {
        requests.request(super::kind::GONE)
    })))?;
    Ok(())
}

/// The first notes of a collection no version is left of.
pub(super) async fn plan<S>(db: &DB<S>, size: usize) -> Result<Option<Plan>>
where
    S: Store + 'static,
{
    let snapshot = db.new_txn(true).await?;
    let read = async {
        let kept = kept(&snapshot.systemstore()?).await?;
        orphans(&snapshot.datastore()?, &kept, size).await
    };
    let read = read.await;
    let _ = snapshot.discard();
    read
}

async fn orphans(
    datastore: &NamespaceView,
    kept: &RapidHashSet<u32>,
    size: usize,
) -> Result<Option<Plan>> {
    let mut budget = workers::Budget::new(256);
    let mut seek = chunk_embed_logs();
    loop {
        // One entry of each log is enough to know whose it is.
        let options = IterOptions::default()
            .with_prefix(chunk_embed_logs())
            .with_start(seek.clone())
            .with_keys_only(true);
        let mut iter = datastore.iterator(options).await?;
        let mut found: Option<Plan> = None;
        let mut entries = 0;
        let mut next = None;
        while let Some(pair) = iter.next().await? {
            budget.spend(1).await;
            let Some(owner) = chunk_embed_log_owner(&pair.key) else {
                continue;
            };
            if found.as_ref().is_some_and(|plan| plan.short_id != owner) {
                break;
            }
            let log = chunk_embed_log(owner);
            if kept.contains(&owner) {
                next = Some(chunk_embed_log_end(owner));
                break;
            }
            if !pair.key.starts_with(log.entry_prefix()) {
                continue;
            }
            let at = position(&pair.key)?;
            let plan = found.get_or_insert(Plan {
                short_id: owner,
                first: at,
                through: at,
                full: false,
            });
            plan.through = at;
            entries += 1;
            if entries >= size {
                plan.full = true;
                break;
            }
        }
        iter.close().await?;
        drop(iter);
        match (found, next) {
            (Some(plan), _) => return Ok(Some(plan)),
            (None, Some(next)) => seek = next,
            (None, None) => return Ok(None),
        }
    }
}

/// The short IDs of the collections that have a version, active or not.
/// Validated: what it finds decides which notes go.
async fn kept(systemstore: &NamespaceView) -> Result<RapidHashSet<u32>> {
    let mut versions = systemstore
        .iterator(
            IterOptions::default()
                .with_prefix(CollectionKey::collection_prefix())
                .with_validation(true),
        )
        .await?;
    let mut kept = RapidHashSet::default();
    while let Some(pair) = versions.next().await? {
        let mut version: CollectionVersion = serde_json::from_slice(&pair.value)
            .map_err(|e| Error::Chunk(format!("unreadable collection version: {e}")))?;
        crate::collection::populate_collection_root_id(systemstore, &mut version).await?;
        kept.insert(version.resolved_root_id());
    }
    versions.close().await?;
    Ok(kept)
}

/// Drops the page's notes, unless the collection came back since.
pub(super) async fn apply(txn: &mut BasicTxn, plan: &Plan) -> Result<Worked<Error>> {
    if kept(&txn.systemstore()).await?.contains(&plan.short_id) {
        return Ok(Worked {
            progressed: true,
            ..Worked::default()
        });
    }
    txn.datastore()
        .truncate_log(&chunk_embed_log(plan.short_id), plan.first..=plan.through)
        .await?;
    Ok(Worked {
        progressed: true,
        full: plan.full,
        ..Worked::default()
    })
}
