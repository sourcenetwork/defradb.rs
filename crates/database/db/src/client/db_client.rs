//! [`Client`] over one node's database: its transaction registry, the runner
//! its exports read through and its document ACP.

use std::sync::Arc;

use defra_core::RequestContext;
use identity::Did;
use query::{QueryExecutor, QueryLimits};
use schema::{CollectionSelector, CollectionVersion};
use storage::corekv::Store;

use super::Client;
use crate::backup::{BackupError, ImportHost, ImportStats};
use crate::block::BlockError;
use crate::{
    AddCollectionError, DbTransactionRegistry, DocAcpError, DocRelationship, DocumentRelationships,
    EncryptedIndexError, RelationshipChange, ViewError,
};

/// The client API of one node.
pub struct DbClient<S>
where
    S: Store + 'static,
{
    registry: Arc<DbTransactionRegistry<S>>,
    runner: Arc<dyn QueryExecutor>,
    document_acp: Arc<dyn acp::DocumentACP>,
    /// `None` on a node that runs without document ACP.
    relationships: Option<DocumentRelationships<S>>,
    query_limits: QueryLimits,
}

impl<S> DbClient<S>
where
    S: Store + 'static,
{
    /// The client API over `registry`, exporting through `runner`, deciding
    /// document access through `document_acp`, the document ACP the node
    /// installed on its database, and parsing view queries within
    /// `query_limits`.
    pub fn new(
        registry: Arc<DbTransactionRegistry<S>>,
        runner: Arc<dyn QueryExecutor>,
        document_acp: Arc<dyn acp::DocumentACP>,
        query_limits: QueryLimits,
    ) -> Self {
        Self {
            relationships: Some(DocumentRelationships::new(
                Arc::clone(&registry),
                Arc::clone(&document_acp),
            )),
            registry,
            runner,
            document_acp,
            query_limits,
        }
    }

    /// This client on a node started without document ACP: it serves no
    /// relationship operation and takes no delegation.
    pub fn without_document_acp(mut self) -> Self {
        self.relationships = None;
        self
    }

    fn relationships(&self) -> Result<&DocumentRelationships<S>, DocAcpError> {
        self.relationships.as_ref().ok_or(DocAcpError::NotEnabled)
    }
}

/// The identity acting in `context`, which a relationship change is made as;
/// the core reads an empty one as none.
fn requestor(context: &RequestContext) -> &str {
    context.identity().unwrap_or_default()
}

/// The caller `context` names, as document ACP decides for it.
fn block_caller(context: &RequestContext) -> Result<acp::Identity, BlockError> {
    let caller = context
        .identity()
        .map(Did::new)
        .transpose()
        .map_err(BlockError::InvalidCaller)?;
    Ok(caller.into())
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl<S> Client for DbClient<S>
where
    S: Store + 'static,
{
    async fn add_collection(
        &self,
        context: &RequestContext,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> Result<Vec<CollectionVersion>, AddCollectionError> {
        self.registry
            .db()
            .add_collection_with(context, sdl, if_exists)
            .await
    }

    async fn add_view(
        &self,
        context: &RequestContext,
        query: &str,
        sdl: &str,
        transform: Option<&str>,
    ) -> Result<Vec<CollectionVersion>, ViewError> {
        self.registry
            .add_view(context, query, sdl, transform, self.query_limits)
            .await
    }

    async fn refresh_views(
        &self,
        context: &RequestContext,
        selector: CollectionSelector,
    ) -> Result<(), ViewError> {
        self.registry.refresh_views_as(context, selector).await
    }

    async fn gc_downsample_histories(
        &self,
        context: &RequestContext,
        names: Option<Vec<String>>,
    ) -> Result<(), ViewError> {
        self.registry.gc_downsample_views_as(context, names).await
    }

    async fn export_backup(
        &self,
        context: &RequestContext,
        collections: &[String],
        pretty: bool,
    ) -> Result<String, BackupError> {
        crate::backup::export_database_as(
            context,
            self.registry.db(),
            &self.runner,
            collections,
            pretty,
        )
        .await
    }

    async fn import_backup(
        &self,
        context: &RequestContext,
        host: &dyn ImportHost,
        data: &str,
    ) -> Result<ImportStats, BackupError> {
        crate::backup::import_database_as(context, self.registry.db(), host, data).await
    }

    async fn print_dump(&self, _context: &RequestContext) -> Result<Vec<String>, BackupError> {
        self.registry.db().print_dump().await
    }

    async fn add_encrypted_index(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<(), EncryptedIndexError> {
        self.registry
            .add_encrypted_index_as(context, collection, field)
            .await
    }

    async fn encrypted_indexes(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> Result<Vec<String>, EncryptedIndexError> {
        self.registry
            .encrypted_indexes_as(context, collection)
            .await
    }

    async fn all_encrypted_indexes(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<(String, Vec<String>)>, EncryptedIndexError> {
        self.registry.all_encrypted_indexes_as(context).await
    }

    async fn delete_encrypted_index(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<(), EncryptedIndexError> {
        self.registry
            .delete_encrypted_index_as(context, collection, field)
            .await
    }

    async fn signed_block_bytes(
        &self,
        context: &RequestContext,
        cid: &str,
    ) -> Result<(Vec<u8>, Vec<u8>), BlockError> {
        // The caller's transaction when the context has one, so a block it
        // wrote and has not committed is found; else a read-only one.
        let caller = block_caller(context)?;
        match context.txn() {
            Some(txn) => self
                .registry
                .signed_block_bytes_in_txn_as(
                    context,
                    &txn.to_string(),
                    Arc::clone(&self.document_acp),
                    cid,
                    &caller,
                )
                .await
                .map_err(|error| BlockError::Access(error.to_string())),
            None => crate::block::verify::authorized_signed_block_bytes_as(
                context,
                self.registry.db(),
                self.document_acp.as_ref(),
                cid,
                &caller,
            )
            .await
            .map_err(BlockError::Access),
        }
    }

    async fn verify_block_signature(
        &self,
        context: &RequestContext,
        cid: &str,
        public_key: &str,
        key_type: crypto::KeyType,
    ) -> Result<(), BlockError> {
        // NAC, the block read and document ACP decide at one view: the
        // caller's transaction, or a read-only one of their own.
        let caller = block_caller(context)?;
        match context.txn() {
            Some(txn) => self
                .registry
                .verify_block_signature_in_txn_as(
                    context,
                    &txn.to_string(),
                    Arc::clone(&self.document_acp),
                    cid,
                    public_key,
                    key_type,
                    &caller,
                )
                .await
                .map_err(|error| BlockError::Access(error.to_string())),
            None => crate::block::verify::verify_block_signature_as(
                context,
                self.registry.db(),
                self.document_acp.as_ref(),
                cid,
                public_key,
                key_type,
                &caller,
            )
            .await
            .map_err(BlockError::Access),
        }
    }

    fn serves_document_acp(&self) -> bool {
        self.relationships.is_some()
    }

    fn caller_of_delegation(
        &self,
        token: &str,
    ) -> Option<Result<acp::AuthenticatedCaller, String>> {
        self.relationships.as_ref()?.caller_of_delegation(token)
    }

    fn relationships_in_transactions(&self) -> bool {
        self.relationships
            .as_ref()
            .is_some_and(DocumentRelationships::changes_in_transactions)
    }

    async fn change_doc_relationship(
        &self,
        context: &RequestContext,
        relationship: DocRelationship<'_>,
        delete: bool,
    ) -> Result<RelationshipChange, DocAcpError> {
        self.relationships()?
            .change_as(context, requestor(context), relationship, delete)
            .await
    }

    async fn observe_doc_relationship(
        &self,
        context: &RequestContext,
        relationship: DocRelationship<'_>,
    ) -> Result<bool, DocAcpError> {
        self.relationships()?
            .observe_as(context, requestor(context), relationship)
            .await
    }

    async fn list_doc_relationships(
        &self,
        context: &RequestContext,
        collection: &str,
        doc_id: &str,
    ) -> Result<Vec<acp::DocumentRelationship>, DocAcpError> {
        self.relationships()?
            .list_as(context, requestor(context), collection, doc_id)
            .await
    }

    async fn check_doc_access(
        &self,
        context: &RequestContext,
        actor: &Did,
        permission: acp::DocumentPermission,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool, DocAcpError> {
        self.relationships()?
            .check_doc_access_as(context, actor, permission, policy_id, resource_name, doc_id)
            .await
    }
}
