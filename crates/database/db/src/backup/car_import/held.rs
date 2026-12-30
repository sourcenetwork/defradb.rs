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
//!
//! The heads of one document merge one after the other. A purge between two
//! of them takes away what the import merged of the document, and the next
//! head would bring back a document without it: that merge stops the import
//! instead ([`MergeError::ImportPurged`]), and the backup imported again
//! restores the whole document.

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
/// arrived, and those it creates with several heads, by DocID, and the
/// backup's header. Only those about to merge are held: a batch's, forgotten
/// once it merged ([`ImportMerges::settled`]), and those with a head still to
/// come, which the import's bound on such heads counts.
#[derive(Default)]
struct Held {
    header: Option<Cid>,
    docs: RapidHashMap<String, HeldDoc>,
}

/// A document about to merge.
#[derive(Clone, Copy)]
struct HeldDoc {
    genesis: Cid,
    /// The import creates it: its marks are the import's own to write.
    created: bool,
    /// The import merged a head of it.
    merged: bool,
    /// Its heads the file has not held yet.
    late: usize,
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
    /// `created` says the import creates it instead, with several heads.
    pub(super) async fn held(&self, doc_id: String, genesis: Cid, created: bool) {
        let doc = HeldDoc {
            genesis,
            created,
            merged: false,
            late: 0,
        };
        self.held.lock().await.docs.insert(doc_id, doc);
    }

    /// The file holds a head of `doc_id` only later: the document is kept
    /// until that head merged.
    pub(super) async fn late(&self, doc_id: &str) {
        if let Some(doc) = self.held.lock().await.docs.get_mut(doc_id) {
            doc.late += 1;
        }
    }

    /// A late head of `doc_id` arrived and its merge is over.
    pub(super) async fn arrived(&self, doc_id: &str) {
        if let Some(doc) = self.held.lock().await.docs.get_mut(doc_id) {
            doc.late = doc.late.saturating_sub(1);
        }
    }

    /// A head of `doc_id` merged.
    pub(super) async fn merged(&self, doc_id: &str) {
        if let Some(doc) = self.held.lock().await.docs.get_mut(doc_id) {
            doc.merged = true;
        }
    }

    /// The documents held so far have merged, but those with a late head.
    pub(super) async fn settled(&self) {
        self.held.lock().await.docs.retain(|_, doc| doc.late > 0);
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
        doc: &HeldDoc,
    ) -> Result<(), MergeError> {
        let genesis = &doc.genesis;
        if doc.created && !doc.merged {
            return Ok(());
        }
        let systemstore = txn.systemstore().map_err(MergeError::Database)?;
        if crate::docid::map::block_has_owners(&systemstore, &genesis.to_string())
            .await
            .map_err(MergeError::from_storage_boundary)?
        {
            return Ok(());
        }
        if doc.merged {
            return Err(MergeError::ImportPurged(doc_id.to_owned()));
        }
        self.mark_created(&systemstore, header, doc_id, genesis)
            .await
            .map_err(MergeError::from_storage_boundary)
    }

    /// Marks `doc_id`, whose genesis is `genesis`, created for this caller
    /// under `header`, unless another caller's import marked the genesis.
    async fn mark_created(
        &self,
        systemstore: &datastore::NamespaceView,
        header: &Cid,
        doc_id: &str,
        genesis: &Cid,
    ) -> crate::Result<()> {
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
                let docs: Vec<(&str, HeldDoc)> = doc_ids
                    .iter()
                    .filter_map(|doc_id| held.docs.get(*doc_id).map(|doc| (*doc_id, *doc)))
                    .collect();
                (header, docs)
            };
            for (doc_id, doc) in held {
                self.created_since(txn, &header, doc_id, &doc).await?;
            }
            Ok(())
        })
    }
}
