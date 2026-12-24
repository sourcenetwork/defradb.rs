//! Providers that show where and when a page asks for its access decisions.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use acp::{DocumentACP, DocumentPermission, Identity};
use async_trait::async_trait;

use crate::common::logged::{self, Path, OWNER};

/// A provider that decides only once it is bound to a transaction, and counts
/// the bindings and the read decisions made through them.
pub(super) struct Decisions {
    inner: Arc<dyn DocumentACP>,
    pub(super) bound: Arc<AtomicUsize>,
    pub(super) checks: Arc<AtomicUsize>,
    decides: bool,
}

impl Decisions {
    pub(super) fn new(inner: Arc<dyn DocumentACP>) -> Self {
        Self {
            inner,
            bound: Arc::default(),
            checks: Arc::default(),
            decides: false,
        }
    }

    fn unbound<T>(&self) -> acp::Result<T> {
        Err(acp::Error::Storage(
            "decided outside the page's transaction".into(),
        ))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentACP for Decisions {
    fn supports_transactions(&self) -> bool {
        true
    }

    fn bind_transaction(&self, view: datastore::NamespaceView) -> Option<Arc<dyn DocumentACP>> {
        self.bound.fetch_add(1, Ordering::SeqCst);
        Some(Arc::new(Self {
            inner: self.inner.bind_transaction(view)?,
            bound: self.bound.clone(),
            checks: self.checks.clone(),
            decides: true,
        }))
    }

    async fn is_doc_registered(
        &self,
        policy: &str,
        resource: &str,
        doc: &str,
    ) -> acp::Result<bool> {
        if !self.decides {
            return self.unbound();
        }
        self.inner.is_doc_registered(policy, resource, doc).await
    }

    async fn logs_objects(&self, policy: &str) -> acp::Result<bool> {
        if !self.decides {
            return self.unbound();
        }
        self.inner.logs_objects(policy).await
    }

    async fn check_doc_access(
        &self,
        actor: &Identity,
        permission: DocumentPermission,
        policy: &str,
        resource: &str,
        doc: &str,
    ) -> acp::Result<bool> {
        if !self.decides {
            return self.unbound();
        }
        self.checks.fetch_add(1, Ordering::SeqCst);
        self.inner
            .check_doc_access(actor, permission, policy, resource, doc)
            .await
    }
}

/// A provider outside every transaction: it answers from `inner`'s committed
/// state and joins no page's transaction. The first time it is asked about
/// `doc`, a delete of `doc` commits, and unregisters it in its transaction,
/// as one that lands while a page is being read. The document's owner deletes
/// it.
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
            let delete = format!(r#"mutation {{ delete_Users(docID: "{doc}") {{ _docID }} }}"#);
            let runner = logged::runner(&self.db, Path::AutoCommit, self.inner.clone());
            let deleted = logged::data(
                &delete,
                runner.execute(logged::request(&delete, Some(OWNER))).await,
            );
            assert_eq!(
                deleted["delete_Users"][0]["_docID"], doc,
                "the delete commits"
            );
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
