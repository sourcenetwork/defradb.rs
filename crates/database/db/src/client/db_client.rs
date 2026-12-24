//! [`Client`] over one node's database: its transaction registry and its
//! document ACP.

use std::sync::Arc;

use defra_core::RequestContext;
use identity::Did;
use query::QueryLimits;
use schema::{CollectionSelector, CollectionVersion};

use super::Client;
use crate::block::BlockError;
use crate::{
    DbTransactionRegistry, DocAcpError, DocRelationship, DocumentRelationships, RelationshipChange,
};

/// The client API of one node.
pub struct DbClient {
    registry: Arc<DbTransactionRegistry>,
    document_acp: Arc<dyn acp::DocumentACP>,
    /// `None` on a node that runs without document ACP.
    relationships: Option<DocumentRelationships>,
    query_limits: QueryLimits,
}

impl DbClient {
    /// The client API over `registry`, deciding document access through
    /// `document_acp`, the document ACP the node installed on its database,
    /// and parsing view queries within `query_limits`.
    pub fn new(
        registry: Arc<DbTransactionRegistry>,
        document_acp: Arc<dyn acp::DocumentACP>,
        query_limits: QueryLimits,
    ) -> Self {
        Self {
            relationships: Some(DocumentRelationships::new(
                Arc::clone(&registry),
                Arc::clone(&document_acp),
            )),
            registry,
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

    fn relationships(&self) -> crate::Result<&DocumentRelationships> {
        self.relationships
            .as_ref()
            .ok_or_else(|| DocAcpError::NotEnabled.into())
    }
}

/// The identity acting in `context`, which a relationship change is made as;
/// the core reads an empty one as none.
fn requestor(context: &RequestContext) -> &str {
    context.identity().unwrap_or_default()
}

/// The caller `context` names, as document ACP decides for it.
fn block_caller(context: &RequestContext) -> crate::Result<acp::Identity> {
    let caller = context
        .identity()
        .map(Did::new)
        .transpose()
        .map_err(BlockError::InvalidCaller)?;
    Ok(caller.into())
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl Client for DbClient {
    async fn add_collection(
        &self,
        context: &RequestContext,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> crate::Result<Vec<CollectionVersion>> {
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
    ) -> crate::Result<Vec<CollectionVersion>> {
        self.registry
            .add_view(context, query, sdl, transform, self.query_limits)
            .await
    }

    async fn refresh_views(
        &self,
        context: &RequestContext,
        selector: CollectionSelector,
    ) -> crate::Result<()> {
        self.registry.refresh_views_as(context, selector).await
    }

    async fn gc_downsample_histories(
        &self,
        context: &RequestContext,
        names: Option<Vec<String>>,
    ) -> crate::Result<()> {
        self.registry.gc_downsample_views_as(context, names).await
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
    async fn export_backup(
        &self,
        context: &RequestContext,
        options: crate::backup::ExportOptions,
    ) -> crate::Result<crate::backup::BackupStream> {
        crate::backup::export_backup_as(context, self.registry.db(), options).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn may_export_backup(&self, context: &RequestContext) -> crate::Result<()> {
        crate::backup::may(
            context,
            self.registry.db(),
            acp::nac::NodePermission::BackupExport,
            crate::DevelopmentOperation::BackupExport,
        )
        .await
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
    async fn import_backup(
        &self,
        context: &RequestContext,
    ) -> crate::Result<crate::backup::BackupUpload> {
        crate::backup::import_backup_as(context, self.registry.db()).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn create_store_backup(
        &self,
        context: &RequestContext,
    ) -> crate::Result<crate::backup::ListedStoreBackup> {
        crate::backup::create_store_backup_as(context, self.registry.db()).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn list_store_backups(
        &self,
        context: &RequestContext,
    ) -> crate::Result<Vec<crate::backup::ListedStoreBackup>> {
        crate::backup::list_store_backups_as(context, self.registry.db()).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn purge_store_backups(
        &self,
        context: &RequestContext,
        keep: usize,
    ) -> crate::Result<()> {
        crate::backup::purge_store_backups_as(context, self.registry.db(), keep).await
    }

    async fn has_collection(&self, context: &RequestContext, name: &str) -> crate::Result<bool> {
        self.registry.db().has_collection_as(context, name).await
    }

    async fn list_actions(
        &self,
        context: &RequestContext,
    ) -> crate::Result<Vec<defra_core::ActionExecution>> {
        self.registry.db().list_actions_as(context).await
    }

    async fn delete_collection_versions(
        &self,
        context: &RequestContext,
        version_ids: Vec<String>,
    ) -> crate::Result<()> {
        self.registry
            .db()
            .delete_collection_versions_batch_as(context, version_ids)
            .await
    }

    async fn delete_collections(
        &self,
        context: &RequestContext,
        names: Vec<String>,
        active_only: bool,
    ) -> crate::Result<()> {
        self.registry
            .db()
            .delete_collections_as(context, names, active_only)
            .await
    }

    async fn prune_history(&self, context: &RequestContext, name: &str) -> crate::Result<usize> {
        let database = self.registry.db();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (run, context, name) = (Arc::clone(database), context.clone(), name.to_owned());
            workers::run_on(
                database.pool(),
                workers::Target::LeastLoaded,
                move || async move { run.prune_history_as(&context, &name).await },
            )
            .await?
        }
        #[cfg(target_arch = "wasm32")]
        {
            database.prune_history_as(context, name).await
        }
    }

    async fn create_index(
        &self,
        context: &RequestContext,
        request: super::CreateIndex<'_>,
    ) -> crate::Result<schema::IndexDescription> {
        super::index::create(&self.registry, context, request).await
    }

    async fn list_indexes(
        &self,
        context: &RequestContext,
        collection: Option<&str>,
    ) -> crate::Result<Vec<crate::index::ClientIndexListing>> {
        super::index::list(&self.registry, context, collection).await
    }

    async fn delete_index(
        &self,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> crate::Result<()> {
        super::index::delete(&self.registry, context, collection, name).await
    }

    async fn print_dump(&self, context: &RequestContext) -> crate::Result<Vec<String>> {
        self.registry.db().print_dump_as(context).await
    }

    async fn add_encrypted_index(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> crate::Result<()> {
        self.registry
            .add_encrypted_index_as(context, collection, field)
            .await
    }

    async fn encrypted_indexes(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> crate::Result<Vec<String>> {
        self.registry
            .encrypted_indexes_as(context, collection)
            .await
    }

    async fn all_encrypted_indexes(
        &self,
        context: &RequestContext,
    ) -> crate::Result<Vec<(String, Vec<String>)>> {
        self.registry.all_encrypted_indexes_as(context).await
    }

    async fn delete_encrypted_index(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> crate::Result<()> {
        self.registry
            .delete_encrypted_index_as(context, collection, field)
            .await
    }

    async fn signed_block_bytes(
        &self,
        context: &RequestContext,
        cid: &str,
    ) -> crate::Result<(Vec<u8>, Vec<u8>)> {
        // The caller's transaction when the context has one, so a block it
        // wrote and has not committed is found; else a read-only one.
        let caller = block_caller(context)?;
        match context.txn() {
            Some(txn) => {
                self.registry
                    .signed_block_bytes_in_txn_as(
                        context,
                        &txn.to_string(),
                        Arc::clone(&self.document_acp),
                        cid,
                        &caller,
                    )
                    .await
            }
            None => {
                crate::block::verify::authorized_signed_block_bytes_as(
                    context,
                    self.registry.db(),
                    self.document_acp.as_ref(),
                    cid,
                    &caller,
                )
                .await
            }
        }
    }

    async fn verify_block_signature(
        &self,
        context: &RequestContext,
        cid: &str,
        public_key: &str,
        key_type: crypto::KeyType,
    ) -> crate::Result<()> {
        // NAC, the block read and document ACP decide at one view: the
        // caller's transaction, or a read-only one of their own.
        let caller = block_caller(context)?;
        match context.txn() {
            Some(txn) => {
                self.registry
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
            }
            None => {
                crate::block::verify::verify_block_signature_as(
                    context,
                    self.registry.db(),
                    self.document_acp.as_ref(),
                    cid,
                    public_key,
                    key_type,
                    &caller,
                )
                .await
            }
        }
    }

    fn serves_document_acp(&self) -> bool {
        self.relationships.is_some()
    }

    fn caller_of_delegation(&self, token: &str) -> Option<crate::Result<identity::auth::Caller>> {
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
    ) -> crate::Result<RelationshipChange> {
        self.relationships()?
            .change_as(context, requestor(context), relationship, delete)
            .await
    }

    async fn observe_doc_relationship(
        &self,
        context: &RequestContext,
        relationship: DocRelationship<'_>,
    ) -> crate::Result<bool> {
        self.relationships()?
            .observe_as(context, requestor(context), relationship)
            .await
    }

    async fn list_doc_relationships(
        &self,
        context: &RequestContext,
        collection: &str,
        doc_id: &str,
    ) -> crate::Result<Vec<acp::DocumentRelationship>> {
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
    ) -> crate::Result<bool> {
        self.relationships()?
            .check_doc_access_as(context, actor, permission, policy_id, resource_name, doc_id)
            .await
    }
}
