use super::store::StoredVersion;
use crate::txn::fence::CommitToken;
use crate::txn::DbTxn;

/// What a patch wrote, for the in-memory follow-up once its transaction
/// commits ([`crate::database::DB::after_patch`]).
pub(crate) struct Patched {
    pub(super) stored: Vec<StoredVersion>,
}

impl crate::database::DB {
    /// Register the lenses the patch committed and rebuild the indexes its
    /// activations owe.
    pub(crate) async fn after_patch(&self, patched: Patched, commit: Option<CommitToken>) {
        for stored in patched.stored {
            self.after_version_stored(stored, commit.as_ref()).await;
        }
        self.settle_owed_reindexes_with_commit(commit.as_ref())
            .await;
    }
}

/// Drops every collection `txn` has cached, so its next lookup of each reads
/// the definitions the patch just wrote in `txn`.
pub(crate) fn forget_cached_collections(txn: &DbTxn) {
    for name in txn.cached_collection_names() {
        txn.uncache_collection(&name);
    }
}
