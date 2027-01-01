//! The node's own scope: its principal acting, outside any transaction.

use db::write::blob_edit::BlobEdit;
use db::write::blob_stream::BlobStream;
use db::BlobSeekReader;
use defra_core::signing::SigningConfig;
use defra_core::{RequestContext, TxnId};
use identity::Did;

use super::{Scope, ScopedNode, TxnNode};
use crate::node_core::NodeCore;
use crate::{Node, Result};

impl Node {
    /// This node acting as `identity`.
    pub fn with_identity(&self, identity: Did) -> ScopedNode<'_> {
        ScopedNode::new(self, Scope::default().with_identity(identity))
    }

    /// This node acting as no one: node and document access control check
    /// its calls as an anonymous caller's, as Go checks a call that names no
    /// identity. Unscoped, [`Node`] acts as its own principal instead.
    pub fn anonymous(&self) -> ScopedNode<'_> {
        ScopedNode::new(self, Scope::default().anonymous())
    }

    /// This node presenting the bearer `token` to a remote document ACP
    /// provider, for the identity the scope acts as; none for `None`.
    pub fn with_bearer<T>(&self, token: T) -> ScopedNode<'_>
    where
        T: Into<Option<String>>,
    {
        ScopedNode::new(self, Scope::default().with_bearer(token.into()))
    }

    /// This node presenting `token` as a delegation bound to the one command
    /// each request sends a remote ACP provider, for the identity the scope
    /// acts as.
    pub fn with_request_delegation(&self, token: String) -> ScopedNode<'_> {
        ScopedNode::new(self, Scope::default().with_request_delegation(token))
    }

    /// This node signing its writes with the caller's own `key`, for the
    /// identity the scope acts as. A key of another identity, or one paired
    /// with a DAC bypass, is refused before anything is written.
    pub fn with_signing(&self, key: SigningConfig) -> ScopedNode<'_> {
        ScopedNode::new(self, Scope::default().with_signing(Some(key)))
    }

    /// This node with document access control bypassed, or not, for its
    /// calls: granted only where node access control lets the scope's
    /// identity bypass it.
    pub fn with_dac_bypass(&self, bypass: bool) -> ScopedNode<'_> {
        ScopedNode::new(self, Scope::default().with_dac_bypass(bypass))
    }

    /// This node's requests tagged with the client tag `origin`, or none for
    /// `None`: the update events its writes publish carry the tag, so a
    /// subscriber that knows it can skip them.
    pub fn with_origin<O>(&self, origin: O) -> ScopedNode<'_>
    where
        O: Into<Option<String>>,
    {
        ScopedNode::new(self, Scope::default().with_origin(origin.into()))
    }

    /// This node's queries working through collection version `version`,
    /// possibly inactive, or the active version for `None`: they read that
    /// version's fields and are authorized as the collection's active version
    /// is (`defra.acp.bind_existing`).
    pub fn with_collection_version<O>(&self, version: O) -> ScopedNode<'_>
    where
        O: Into<Option<String>>,
    {
        ScopedNode::new(
            self,
            Scope::default().with_collection_version(version.into()),
        )
    }

    /// This node running in the explicit transaction `id`, begun elsewhere.
    /// The transaction stays the caller's: dropping the scope leaves it open.
    pub fn with_transaction(&self, id: TxnId) -> TxnNode<'_> {
        TxnNode::external(self, Scope::default(), id)
    }

    /// Begin an explicit transaction owned by the node's principal and
    /// scope this node to it. Dropping the scope unfinalized abandons it.
    /// Begun as a request: a shutting-down node refuses it.
    pub async fn new_txn(&self, read_only: bool) -> Result<TxnNode<'_>> {
        TxnNode::begin(self, Scope::default(), read_only).await
    }

    fn in_scope(&self) -> (NodeCore<'_>, RequestContext) {
        (self.core(), Scope::default().context(self))
    }

    /// Open a writer for the Blob `field` of `collection`: it takes a value of
    /// any size in chunks, outside any transaction, and answers the hash and
    /// size a write of the same caller may name it by.
    pub async fn write_blob(&self, collection: &str, field: &str) -> Result<BlobStream> {
        let (_, context) = self.in_scope();
        Ok(self
            .database()
            .write_blob(&context, collection, field)
            .await?)
    }

    /// Open a reader on the value the Blob `field` of `doc_id` holds, at
    /// `version` (a commit of the document) or now. What this caller may query
    /// is checked here once. Pieces this node lacks are fetched from peers as
    /// they are read, outside any transaction.
    pub async fn read_blob(
        &self,
        collection: &str,
        doc_id: &str,
        field: &str,
        version: Option<&str>,
    ) -> Result<BlobSeekReader> {
        let (_, context) = self.in_scope();
        self.read_blob_in(&context, collection, doc_id, field, version)
            .await
    }

    /// Open a writer that keeps `at` bytes of the Blob `field` of `doc_id`, takes
    /// new bytes, and ends with the old value from `resume` on. The old value is
    /// the current one, or that of the commit `version`.
    pub async fn edit_blob(
        &self,
        collection: &str,
        doc_id: &str,
        field: &str,
        version: Option<&str>,
        at: u64,
        resume: u64,
    ) -> Result<BlobEdit> {
        let (_, context) = self.in_scope();
        let base = self
            .read_blob_in(&context, collection, doc_id, field, version)
            .await?;
        Ok(self
            .database()
            .edit_blob(&context, collection, field, base, at, resume)
            .await?)
    }

    transactional_ops!(forward);
    standalone_ops!(forward);
}
