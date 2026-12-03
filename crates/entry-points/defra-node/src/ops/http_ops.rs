//! The node's operations behind the HTTP server's router traits: views,
//! backups, the store dump, document ACP relationships, encrypted indexes and block
//! signatures run the same core operations the node's own calls do.
//!
//! A request runs as the identity it carries, or as none: it never acts as
//! the node.

use std::sync::Arc;

use defra_core::RequestContext;
use defra_http::router::{
    BackupOperations, BlockOperations, DocRelationshipChange, DocumentAcpOperations,
    DumpOperations, EncryptedIndexInfo, EncryptedIndexOperations, ImportResult, ViewOperations,
};
use defra_http::HttpError;
use schema::CollectionVersion;

use super::handle::NodeOps;
use super::EncryptedIndexListing;

/// [`NodeOps`] serving one request.
#[derive(Clone)]
pub(crate) struct HttpNodeOps {
    ops: NodeOps,
    /// The request these operations serve, once bound to it.
    context: Option<RequestContext>,
}

impl HttpNodeOps {
    pub(crate) fn new(ops: NodeOps) -> Arc<Self> {
        Arc::new(Self { ops, context: None })
    }

    fn bound(&self, context: &RequestContext) -> Arc<Self> {
        Arc::new(Self {
            ops: self.ops.clone(),
            context: Some(context.clone()),
        })
    }

    fn context(&self) -> RequestContext {
        RequestContext::bound_or_ambient(self.context.as_ref()).into_owned()
    }

    /// The bound request, when it acts as `requestor`.
    fn request_as(&self, requestor: Option<&identity::Did>) -> defra_http::Result<RequestContext> {
        let context = self.context();
        if context.identity() == requestor.map(identity::Did::as_str) {
            Ok(context)
        } else {
            Err(HttpError::BadRequest(
                "request identity mismatch".to_owned(),
            ))
        }
    }
}

fn http_error(error: crate::Error) -> HttpError {
    use crate::Error;

    match error {
        Error::Db(source) | Error::Backup(source) | Error::BlockAccess(source) => {
            HttpError::Database(Arc::new(source))
        }
        Error::View(source) => HttpError::Database(Arc::new(source.into())),
        Error::WorkerPoolCall(source) => HttpError::Worker(source),
        Error::DocAcp(source) => HttpError::DocumentAcp(Arc::new(source)),
        Error::Acp(source) => HttpError::DocumentAcp(Arc::new(source.into())),
        Error::DacPolicy(source) => HttpError::DocumentAcp(Arc::new(source.into())),
        Error::InvalidIdentityDid(source) => {
            HttpError::DocumentAcp(Arc::new(db::DocAcpError::InvalidIdentityDid(source)))
        }
        Error::EncryptedIndex(source) => HttpError::EncryptedIndex(Arc::new(source)),
        Error::Query(source) => HttpError::Query(Arc::new(source)),
        Error::Transaction(source) => HttpError::Query(Arc::new(source.into())),
        other => HttpError::Operation(other.to_string()),
    }
}

fn info(collection: &str, listing: EncryptedIndexListing) -> EncryptedIndexInfo {
    EncryptedIndexInfo {
        collection: collection.to_owned(),
        field_name: listing.field_name,
        index_type: listing.index_type,
    }
}

#[async_trait::async_trait]
impl ViewOperations for HttpNodeOps {
    fn bind_request(&self, context: &RequestContext) -> Option<Arc<dyn ViewOperations>> {
        Some(self.bound(context))
    }

    async fn add_view(
        &self,
        gql_query: &str,
        sdl: &str,
        transform: Option<&str>,
    ) -> defra_http::Result<Vec<CollectionVersion>> {
        self.ops
            .add_view(&self.context(), gql_query, sdl, transform)
            .await
            .map_err(http_error)
    }

    async fn refresh_views(&self, options: db::CollectionSelector) -> defra_http::Result<()> {
        self.ops
            .refresh_views(&self.context(), options)
            .await
            .map_err(http_error)
    }

    async fn gc_downsample_histories(&self, names: Option<Vec<String>>) -> defra_http::Result<()> {
        let (registry, context) = (self.ops.txn_registry.clone(), self.context());
        self.ops
            .on_pool(move || async move {
                Ok::<_, crate::Error>(registry.gc_downsample_views_as(&context, names).await?)
            })
            .await
            .map_err(http_error)
    }
}

#[async_trait::async_trait]
impl BackupOperations for HttpNodeOps {
    fn bind_request(&self, context: &RequestContext) -> Option<Arc<dyn BackupOperations>> {
        Some(self.bound(context))
    }

    async fn export(
        &self,
        collections: Option<Vec<String>>,
        pretty: bool,
    ) -> defra_http::Result<String> {
        self.ops
            .export_backup(self.context(), collections.unwrap_or_default(), pretty)
            .await
            .map_err(http_error)
    }

    async fn import(
        &self,
        data: &str,
        host: &dyn db::backup::ImportHost,
    ) -> defra_http::Result<ImportResult> {
        self.ops
            .import_backup_with(self.context(), host, data)
            .await
            .map(ImportResult::from)
            .map_err(http_error)
    }
}

#[async_trait::async_trait]
impl DumpOperations for HttpNodeOps {
    async fn print_dump(&self) -> defra_http::Result<Vec<String>> {
        self.ops.print_dump().await.map_err(http_error)
    }
}

#[async_trait::async_trait]
impl DocumentAcpOperations for HttpNodeOps {
    /// A provider that joins the transaction applies the change in it; a
    /// remote one that keeps what is owed to it has it staged in it, under
    /// the credential the request carries for its caller.
    fn supports_transactional_relationships(&self) -> bool {
        let acp = &self.ops.document_acp;
        acp.supports_transactions() || acp.stages_relationship_changes()
    }

    async fn change_doc_relationship(
        &self,
        requestor: Option<&identity::Did>,
        target_actor: &str,
        collection: &str,
        doc_id: &str,
        relation: &str,
        delete: bool,
    ) -> defra_http::Result<DocRelationshipChange> {
        let context = self.request_as(requestor)?;
        let acp = self.ops.acp_ops.clone();
        let args = Relationship::new(requestor, target_actor, collection, doc_id, relation);
        let change = self
            .ops
            .on_acp(move || async move {
                let Relationship(identity, target, collection, doc_id, relation) = args;
                acp.change_dac_actor_relationship(
                    &context,
                    &identity,
                    crate::acp_ops::transactional::Relationship {
                        collection: &collection,
                        doc_id: &doc_id,
                        relation: &relation,
                        target: &target,
                    },
                    delete,
                )
                .await
            })
            .await
            .map_err(http_error)?;
        Ok(match change {
            crate::RelationshipChange::Applied { existed } => {
                DocRelationshipChange::Applied { existed }
            }
            crate::RelationshipChange::Staged {
                seq,
                authority_checked,
            } => DocRelationshipChange::Staged {
                seq,
                authority_checked,
            },
        })
    }

    fn caller_of_delegation(
        &self,
        token: &str,
    ) -> Option<defra_http::Result<acp::AuthenticatedCaller>> {
        self.ops
            .document_acp
            .caller_of_delegation(token)
            .map(|value| value.map_err(defra_http::HttpError::from))
    }

    fn bind_request(&self, context: &RequestContext) -> Option<Arc<dyn DocumentAcpOperations>> {
        Some(self.bound(context))
    }

    async fn check_doc_access(
        &self,
        actor: &identity::Did,
        permission: acp::DocumentPermission,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> defra_http::Result<bool> {
        let context = self
            .context
            .clone()
            .ok_or_else(|| HttpError::Unauthorized("authentication required".to_owned()))?;
        let acp = self.ops.acp_ops.clone();
        let actor = actor.clone();
        let (policy, resource, doc) = (
            policy_id.to_owned(),
            resource_name.to_owned(),
            doc_id.to_owned(),
        );
        self.ops
            .on_acp(move || async move {
                acp.check_doc_access(&context, &actor, permission, &policy, &resource, &doc)
                    .await
            })
            .await
            .map_err(http_error)
    }

    async fn add_doc_relationship(
        &self,
        requestor: Option<&identity::Did>,
        target_actor: &str,
        collection: &str,
        doc_id: &str,
        relation: &str,
    ) -> defra_http::Result<bool> {
        let context = self.request_as(requestor)?;
        let acp = self.ops.acp_ops.clone();
        let args = Relationship::new(requestor, target_actor, collection, doc_id, relation);
        self.ops
            .on_acp(move || async move {
                let Relationship(identity, target, collection, doc_id, relation) = args;
                acp.add_dac_actor_relationship(
                    &context,
                    &identity,
                    &collection,
                    &doc_id,
                    &relation,
                    &target,
                )
                .await
            })
            .await
            // The core answers whether it existed already; the trait, whether it is new.
            .map(|existed| !existed)
            .map_err(http_error)
    }

    async fn observe_doc_actor_relationship(
        &self,
        requestor: &identity::Did,
        collection: &str,
        doc_id: &str,
        relation: &str,
        target: &str,
    ) -> defra_http::Result<bool> {
        let context = self.request_as(Some(requestor))?;
        let acp = self.ops.acp_ops.clone();
        let identity = requestor.to_string();
        let (collection, doc_id, relation, target) = (
            collection.to_owned(),
            doc_id.to_owned(),
            relation.to_owned(),
            target.to_owned(),
        );
        self.ops
            .on_acp(move || async move {
                acp.observe_dac_actor_relationship(
                    &context,
                    &identity,
                    crate::acp_ops::transactional::Relationship {
                        collection: &collection,
                        doc_id: &doc_id,
                        relation: &relation,
                        target: &target,
                    },
                )
                .await
            })
            .await
            .map_err(http_error)
    }

    async fn list_doc_relationships(
        &self,
        requestor: &identity::Did,
        collection: &str,
        doc_id: &str,
    ) -> defra_http::Result<Vec<acp::DocumentRelationship>> {
        let context = self.request_as(Some(requestor))?;
        let acp = self.ops.acp_ops.clone();
        let identity = requestor.to_string();
        let (collection, doc_id) = (collection.to_owned(), doc_id.to_owned());
        self.ops
            .on_acp(move || async move {
                acp.list_dac_relationships(&context, &identity, &collection, &doc_id)
                    .await
            })
            .await
            .map_err(http_error)
    }

    async fn delete_doc_relationship(
        &self,
        requestor: Option<&identity::Did>,
        target_actor: &str,
        collection: &str,
        doc_id: &str,
        relation: &str,
    ) -> defra_http::Result<bool> {
        let context = self.request_as(requestor)?;
        let acp = self.ops.acp_ops.clone();
        let args = Relationship::new(requestor, target_actor, collection, doc_id, relation);
        self.ops
            .on_acp(move || async move {
                let Relationship(identity, target, collection, doc_id, relation) = args;
                acp.delete_dac_actor_relationship(
                    &context,
                    &identity,
                    &collection,
                    &doc_id,
                    &relation,
                    &target,
                )
                .await
            })
            .await
            .map_err(http_error)
    }
}

/// A relationship change's requestor, target, collection, document and
/// relation, owned so they move onto the pool.
struct Relationship(String, String, String, String, String);

impl Relationship {
    fn new(
        requestor: Option<&identity::Did>,
        target: &str,
        collection: &str,
        doc_id: &str,
        relation: &str,
    ) -> Self {
        Self(
            // The core reads an empty identity as none.
            requestor.map(ToString::to_string).unwrap_or_default(),
            target.to_owned(),
            collection.to_owned(),
            doc_id.to_owned(),
            relation.to_owned(),
        )
    }
}

#[async_trait::async_trait]
impl EncryptedIndexOperations for HttpNodeOps {
    fn bind_request(&self, context: &RequestContext) -> Option<Arc<dyn EncryptedIndexOperations>> {
        Some(self.bound(context))
    }

    async fn add_encrypted_index(
        &self,
        collection: &str,
        field_name: &str,
    ) -> defra_http::Result<EncryptedIndexInfo> {
        let context = self.context();
        self.ops
            .add_encrypted_index(&context, &context, collection, field_name)
            .await
            .map(|listing| info(collection, listing))
            .map_err(http_error)
    }

    async fn list_encrypted_indexes(
        &self,
        collection: Option<&str>,
    ) -> defra_http::Result<Vec<EncryptedIndexInfo>> {
        let context = self.context();
        match collection {
            Some(name) => self
                .ops
                .list_encrypted_indexes(&context, &context, name)
                .await
                .map(|all| all.into_iter().map(|one| info(name, one)).collect())
                .map_err(http_error),
            None => self
                .ops
                .list_all_encrypted_indexes(&context, &context)
                .await
                .map(|all| {
                    all.into_iter()
                        .flat_map(|(name, indexes)| {
                            indexes.into_iter().map(move |one| info(&name, one))
                        })
                        .collect()
                })
                .map_err(http_error),
        }
    }

    async fn delete_encrypted_index(
        &self,
        collection: &str,
        field_name: &str,
    ) -> defra_http::Result<()> {
        let context = self.context();
        self.ops
            .delete_encrypted_index(&context, &context, collection, field_name)
            .await
            .map_err(http_error)
    }
}

#[async_trait::async_trait]
impl BlockOperations for HttpNodeOps {
    fn bind_request(&self, context: &RequestContext) -> Option<Arc<dyn BlockOperations>> {
        Some(self.bound(context))
    }

    async fn signed_block_bytes(
        &self,
        cid: &str,
        _caller_did: Option<&str>,
    ) -> defra_http::Result<(Vec<u8>, Vec<u8>)> {
        let context = self.context();
        let caller: acp::Identity = super::request::acting_identity(&context)
            .map_err(http_error)?
            .into();
        let (database, acp, cid) = (
            self.ops.database.clone(),
            self.ops.document_acp.clone(),
            cid.to_owned(),
        );
        self.ops
            .on_pool(move || async move {
                db::block::verify::authorized_signed_block_bytes_as(
                    &context,
                    &database,
                    acp.as_ref(),
                    &cid,
                    &caller,
                )
                .await
                .map_err(crate::Error::BlockAccess)
            })
            .await
            .map_err(http_error)
    }

    async fn verify_signature(
        &self,
        cid: &str,
        public_key: &str,
        key_type: Option<&str>,
        _caller_did: Option<&str>,
    ) -> defra_http::Result<()> {
        let key_type = match key_type.unwrap_or("secp256k1") {
            "ed25519" => crypto::KeyType::Ed25519,
            "secp256k1" => crypto::KeyType::Secp256k1,
            "secp256r1" => crypto::KeyType::Secp256r1,
            other => {
                return Err(HttpError::BadRequest(format!(
                    "unsupported key type: {other}"
                )))
            }
        };
        self.ops
            .verify_block_signature(&self.context(), cid, public_key, key_type)
            .await
            .map_err(http_error)
    }
}
