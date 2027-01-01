//! A node acting as a caller, outside any transaction.

use db::write::blob_edit::BlobEdit;
use db::write::blob_stream::BlobStream;
use db::BlobSeekReader;
use defra_core::signing::SigningConfig;
use defra_core::{RequestContext, TxnId};
use identity::Did;
use query::{QueryRequest, QueryResponse};

use super::{Scope, TxnNode};
use crate::node_core::NodeCore;
use crate::{Node, Result};

/// A [`Node`] acting as the caller [`Node::with_identity`],
/// [`Node::anonymous`], [`Node::with_bearer`], [`Node::with_signing`] or
/// [`Node::with_dac_bypass`] named. Each operation is [`Node`]'s, acting as
/// that caller.
#[derive(Clone)]
pub struct ScopedNode<'n> {
    node: &'n Node,
    scope: Scope,
}

impl<'n> ScopedNode<'n> {
    pub(super) fn new(node: &'n Node, scope: Scope) -> Self {
        Self { node, scope }
    }

    fn in_scope(&self) -> (NodeCore<'n>, RequestContext) {
        (self.node.core(), self.scope.context(self.node))
    }

    /// This scope acting as `identity` instead.
    #[must_use]
    pub fn with_identity(self, identity: Did) -> Self {
        Self::new(self.node, self.scope.with_identity(identity))
    }

    /// This scope acting as no one instead. See [`Node::anonymous`].
    #[must_use]
    pub fn anonymous(self) -> Self {
        Self::new(self.node, self.scope.anonymous())
    }

    /// This scope presenting the bearer `token` instead; none for `None`.
    #[must_use]
    pub fn with_bearer<T>(self, token: T) -> Self
    where
        T: Into<Option<String>>,
    {
        Self::new(self.node, self.scope.with_bearer(token.into()))
    }

    /// This scope presenting `token` as the caller's delegation bound to the
    /// one command each request sends a remote ACP provider: a provider that
    /// knows such delegations takes it for that command and for nothing
    /// else.
    #[must_use]
    pub fn with_request_delegation(self, token: String) -> Self {
        Self::new(self.node, self.scope.with_request_delegation(token))
    }

    /// This scope signing with the caller's own `key` instead, or with none
    /// for `None`. See [`Node::with_signing`].
    #[must_use]
    pub fn with_signing<K>(self, key: K) -> Self
    where
        K: Into<Option<SigningConfig>>,
    {
        Self::new(self.node, self.scope.with_signing(key.into()))
    }

    /// This scope with document access control bypassed, or not. See
    /// [`Node::with_dac_bypass`].
    #[must_use]
    pub fn with_dac_bypass(self, bypass: bool) -> Self {
        Self::new(self.node, self.scope.with_dac_bypass(bypass))
    }

    /// This scope's requests tagged with `origin` instead, or with none for
    /// `None`. See [`Node::with_origin`].
    #[must_use]
    pub fn with_origin<O>(self, origin: O) -> Self
    where
        O: Into<Option<String>>,
    {
        Self::new(self.node, self.scope.with_origin(origin.into()))
    }

    /// This scope's queries working through collection version `version`,
    /// possibly inactive, or the active version for `None`. See
    /// [`Node::with_collection_version`].
    pub fn with_collection_version(self, version: Option<String>) -> Self {
        Self::new(self.node, self.scope.with_collection_version(version))
    }

    /// This scope running in the explicit transaction `id`, begun elsewhere.
    /// See [`Node::with_transaction`].
    pub fn with_transaction(self, id: TxnId) -> TxnNode<'n> {
        TxnNode::external(self.node, self.scope, id)
    }

    /// Begin an explicit transaction owned by this scope's caller and scope
    /// to it. See [`Node::new_txn`].
    pub async fn new_txn(self, read_only: bool) -> Result<TxnNode<'n>> {
        TxnNode::begin(self.node, self.scope, read_only).await
    }

    /// Run the GraphQL `query` as this scope's caller. A caller's key signs
    /// once admitted; without one the node signs with its own key. Errors
    /// are in the response.
    pub async fn execute(&self, query: &str) -> QueryResponse {
        let (core, context) = self.in_scope();
        core.execute_as(&context, query).await
    }

    /// Run `request` in this scope: as its caller, with its bearer, key and
    /// DAC bypass. Errors are in the response.
    pub async fn execute_request(&self, request: QueryRequest) -> QueryResponse {
        let (core, context) = self.in_scope();
        core.execute_request(&context, request)
            .await
            .unwrap_or_else(crate::Error::into_response)
    }

    /// Open a writer for the Blob `field` of `collection`: it takes a value of
    /// any size in chunks, outside any transaction, and answers the hash and
    /// size a write of the same caller may name it by.
    pub async fn write_blob(&self, collection: &str, field: &str) -> Result<BlobStream> {
        let (_, context) = self.in_scope();
        Ok(self
            .node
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
        self.node
            .read_blob_in(&context, collection, doc_id, field, version)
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
            .node
            .read_blob_in(&context, collection, doc_id, field, version)
            .await?;
        Ok(self
            .node
            .database()
            .edit_blob(&context, collection, field, base, at, resume)
            .await?)
    }

    transactional_ops!(forward);
    standalone_ops!(forward);
}
