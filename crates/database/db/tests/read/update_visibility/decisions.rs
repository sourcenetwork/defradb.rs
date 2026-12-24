//! Providers that show where and when a page asks for its access decisions.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use acp::{DocumentACP, DocumentPermission, Identity};
use async_trait::async_trait;

/// A provider outside every transaction: it answers from `inner`'s committed
/// state and joins no page's transaction. The first time it is asked about
/// `doc`, a delete of `doc` commits, and unregisters it in its transaction,
/// as one that lands while a page is being read.
pub(super) struct DeletesMidPage {
    inner: Arc<dyn DocumentACP>,
    db: Arc<db::DB<storage::RegolithStore>>,
    doc: String,
    deleted: AtomicUsize,
}

impl DeletesMidPage {
    pub(super) fn new(
        inner: Arc<dyn DocumentACP>,
        db: Arc<db::DB<storage::RegolithStore>>,
        doc: String,
    ) -> Self {
        Self {
            inner,
            db,
            doc,
            deleted: AtomicUsize::new(0),
        }
    }

    /// The same provider outside every transaction, deleting nothing.
    pub(super) fn outside(
        inner: Arc<dyn DocumentACP>,
        db: Arc<db::DB<storage::RegolithStore>>,
    ) -> Self {
        Self::new(inner, db, String::new())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentACP for DeletesMidPage {
    async fn is_doc_registered(
        &self,
        policy: &str,
        resource: &str,
        doc: &str,
    ) -> acp::Result<bool> {
        if doc == self.doc && self.deleted.fetch_add(1, Ordering::SeqCst) == 0 {
            use query::DocMutator as _;
            db::AutoCommitMutator::new(self.db.clone())
                .delete("Users", &doc.parse().expect("a DocID"))
                .await
                .expect("the delete to commit");
        }
        self.inner.is_doc_registered(policy, resource, doc).await
    }

    async fn check_doc_access(
        &self,
        actor: &Identity,
        permission: DocumentPermission,
        policy: &str,
        resource: &str,
        doc: &str,
    ) -> acp::Result<bool> {
        self.inner
            .check_doc_access(actor, permission, policy, resource, doc)
            .await
    }
}
