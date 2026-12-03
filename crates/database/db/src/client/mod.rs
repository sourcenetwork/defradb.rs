//! The client API: every operation a client asks a node for, as Go's
//! `client.DB` keeps them, behind one trait. HTTP, the CLI's server, the
//! embedded node's server and the P2P RPC translate their requests into these
//! calls and their errors into their own answers; none of them implements an
//! operation itself.
//!
//! Every call runs as the caller `context` names, in the transaction it
//! carries when it carries one. Errors are the core's typed errors, whose
//! texts are Go's.

mod db_client;

use defra_core::thread_bounds::MaybeSendSync;
use defra_core::RequestContext;
use identity::Did;
use schema::{CollectionSelector, CollectionVersion};

use crate::backup::{BackupError, ImportHost, ImportStats};
use crate::block::BlockError;
use crate::{
    AddCollectionError, DocAcpError, DocRelationship, EncryptedIndexError, RelationshipChange,
    ViewError,
};

pub use db_client::DbClient;

/// The operations a client asks a node for.
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
pub trait Client: MaybeSendSync {
    /// Go's `AddCollection`: the collections the SDL defines, created at once,
    /// with `if_exists` deciding what a collection that already exists does.
    async fn add_collection(
        &self,
        context: &RequestContext,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> Result<Vec<CollectionVersion>, AddCollectionError>;

    /// Go's `AddView`: a view over `query` with the shape `sdl` defines,
    /// through the lens `transform` names when it names one.
    async fn add_view(
        &self,
        context: &RequestContext,
        query: &str,
        sdl: &str,
        transform: Option<&str>,
    ) -> Result<Vec<CollectionVersion>, ViewError>;

    /// Go's `RefreshViews`: the materialized views `selector` picks.
    async fn refresh_views(
        &self,
        context: &RequestContext,
        selector: CollectionSelector,
    ) -> Result<(), ViewError>;

    /// The retention clean-up of the downsample views `names` lists, or of
    /// every one.
    async fn gc_downsample_histories(
        &self,
        context: &RequestContext,
        names: Option<Vec<String>>,
    ) -> Result<(), ViewError>;

    /// Go's `BasicExport`: the documents of `collections`, or of every
    /// collection when it is empty, as JSON.
    async fn export_backup(
        &self,
        context: &RequestContext,
        collections: &[String],
        pretty: bool,
    ) -> Result<String, BackupError>;

    /// Go's `BasicImport` of `data`: every create and relation patch is a
    /// request sent through `host`, the request path of the edge the import
    /// came in by.
    async fn import_backup(
        &self,
        context: &RequestContext,
        host: &dyn ImportHost,
        data: &str,
    ) -> Result<ImportStats, BackupError>;

    /// Go's `PrintDump`: every key and value of the store, one line each.
    async fn print_dump(&self, context: &RequestContext) -> Result<Vec<String>, BackupError>;

    /// Go's `AddEncryptedIndex`: an equality index on `field` of `collection`.
    async fn add_encrypted_index(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<(), EncryptedIndexError>;

    /// Go's `ListEncryptedIndexes`: the encrypted fields of `collection`.
    async fn encrypted_indexes(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> Result<Vec<String>, EncryptedIndexError>;

    /// Go's `ListAllEncryptedIndexes`: every collection's encrypted fields, by
    /// collection name; a collection without one is left out.
    async fn all_encrypted_indexes(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<(String, Vec<String>)>, EncryptedIndexError>;

    /// Go's `DeleteEncryptedIndex`.
    async fn delete_encrypted_index(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<(), EncryptedIndexError>;

    /// The canonical bytes of the signed block `cid` and its detached
    /// signature, once the caller may read its document, so the caller can
    /// check content addressing and authorship itself. Read in the context's
    /// transaction when it has one.
    async fn signed_block_bytes(
        &self,
        context: &RequestContext,
        cid: &str,
    ) -> Result<(Vec<u8>, Vec<u8>), BlockError>;

    /// Go's `VerifySignature`: the block `cid` was signed by `public_key`.
    async fn verify_block_signature(
        &self,
        context: &RequestContext,
        cid: &str,
        public_key: &str,
        key_type: crypto::KeyType,
    ) -> Result<(), BlockError>;

    /// Whether the node runs document ACP: without it the relationship
    /// operations below are refused with [`DocAcpError::NotEnabled`].
    fn serves_document_acp(&self) -> bool;

    /// The DID that signed `token`, when `token` is a delegation the node's
    /// document ACP may act under now for that DID. `None` when it is not a
    /// delegation, or the node runs no document ACP.
    fn caller_of_delegation(&self, token: &str)
        -> Option<Result<acp::AuthenticatedCaller, String>>;

    /// Whether a relationship change in a named transaction is made in it:
    /// applied there by a document ACP that joins transactions, or staged
    /// there as owed to a remote one.
    fn relationships_in_transactions(&self) -> bool;

    /// Go's `AddDACActorRelationship` (`delete` false) or
    /// `DeleteDACActorRelationship`, as the caller, saying whether it was
    /// applied or staged.
    async fn change_doc_relationship(
        &self,
        context: &RequestContext,
        relationship: DocRelationship<'_>,
        delete: bool,
    ) -> Result<RelationshipChange, DocAcpError>;

    /// Whether `relationship` holds exactly, as the caller sees it.
    async fn observe_doc_relationship(
        &self,
        context: &RequestContext,
        relationship: DocRelationship<'_>,
    ) -> Result<bool, DocAcpError>;

    /// Every relationship on a document, for its owner or a caller holding a
    /// relation that manages one on that resource.
    async fn list_doc_relationships(
        &self,
        context: &RequestContext,
        collection: &str,
        doc_id: &str,
    ) -> Result<Vec<acp::DocumentRelationship>, DocAcpError>;

    /// Whether `actor` holds `permission` on a document: a read-only preview
    /// of the document ACP decision.
    async fn check_doc_access(
        &self,
        context: &RequestContext,
        actor: &Did,
        permission: acp::DocumentPermission,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool, DocAcpError>;
}
