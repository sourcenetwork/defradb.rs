//! The import's part of each of its merge transactions
//! (`defra.backup.car.import`, `defra.backup.car.import.populated`).
//!
//! Each merge first checks, in its transaction, that the caller may still
//! import. Whether a document is one the node held is decided when its record
//! arrives, and decided again in each merge of it: a purge that commits in
//! between leaves no document of the node owning its genesis, so that merge
//! creates the document again, and marks it created for this caller in the
//! same transaction. Its owner and relationships are then restored with it,
//! as for any document the import creates, rather than the document coming
//! back with none. The owners are read by a validated scan, so a purge that
//! commits after the read and before the merge runs the merge again.

use cid::Cid;
use defra_core::thread_bounds::MaybeBoxFuture;
use defra_core::RequestContext;
use rapidhash::RapidHashMap;

use super::record;
use crate::merge::{ImportWrite, MergeError};
use crate::txn::DbTxn;
use crate::DB;

/// What an import's merges check and decide.
pub(super) struct ImportMerges {
    caller: RequestContext,
    held: regolith::sync::Mutex<Held>,
}

/// The documents the import found the node holding when their records
/// arrived, by DocID, with their genesis, and the backup's header. Only those
/// about to merge are held: a batch's, forgotten once it merged
/// ([`ImportMerges::settled`]), so never more than a batch counts.
#[derive(Default)]
struct Held {
    header: Option<Cid>,
    docs: RapidHashMap<String, Cid>,
}

impl ImportMerges {
    pub(super) fn new(caller: RequestContext) -> Self {
        Self {
            caller,
            held: regolith::sync::Mutex::new(Held::default()),
        }
    }

    /// The backup's header, which the marks of what the import creates are
    /// under.
    pub(super) async fn header(&self, header: Cid) {
        self.held.lock().await.header = Some(header);
    }

    /// The node held the document `doc_id`, whose genesis is `genesis`, when
    /// its record arrived.
    pub(super) async fn held(&self, doc_id: String, genesis: Cid) {
        self.held.lock().await.docs.insert(doc_id, genesis);
    }

    /// The documents held so far have merged. A head the file holds only
    /// later registers its document again before it merges
    /// (`Restore::merge_awaited`).
    pub(super) async fn settled(&self) {
        self.held.lock().await.docs.clear();
    }

    #[cfg(test)]
    pub(super) async fn count(&self) -> usize {
        self.held.lock().await.docs.len()
    }

    /// Marks `doc_id` created for this caller under `header`, in `txn`, when
    /// no document of the node owns `genesis` any more: a purge committed
    /// since its record arrived, and this merge creates it again. A genesis
    /// another caller's import marked first stays that caller's.
    async fn created_since(
        &self,
        txn: &DbTxn,
        header: &Cid,
        doc_id: &str,
        genesis: &Cid,
    ) -> crate::Result<()> {
        let systemstore = txn.systemstore()?;
        if crate::docid::map::block_has_owners(&systemstore, &genesis.to_string()).await? {
            return Ok(());
        }
        let caller = record::caller_value(&self.caller);
        let mark = record::genesis_mark(header, genesis);
        match systemstore.get(&mark).await? {
            Some(marked) if marked.as_ref() != caller.as_slice() => return Ok(()),
            Some(_) => {}
            None => systemstore.set(&mark, &caller).await?,
        }
        systemstore
            .set(&record::doc_mark(header, doc_id), &caller)
            .await?;
        Ok(())
    }
}

impl ImportWrite for ImportMerges {
    fn begin<'a>(
        &'a self,
        db: &'a DB,
        txn: &'a DbTxn,
        doc_ids: &'a [&'a str],
    ) -> MaybeBoxFuture<'a, Result<(), MergeError>> {
        Box::pin(async move {
            crate::backup::allowed_in(&self.caller, db, txn)
                .await
                .map_err(MergeError::import_refused)?;
            let (header, held) = {
                let held = self.held.lock().await;
                let Some(header) = held.header else {
                    return Ok(());
                };
                let docs: Vec<(&str, Cid)> = doc_ids
                    .iter()
                    .filter_map(|doc_id| held.docs.get(*doc_id).map(|genesis| (*doc_id, *genesis)))
                    .collect();
                (header, docs)
            };
            for (doc_id, genesis) in held {
                self.created_since(txn, &header, doc_id, &genesis)
                    .await
                    .map_err(MergeError::from_storage_boundary)?;
            }
            Ok(())
        })
    }
}
