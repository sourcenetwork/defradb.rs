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
mod index;
pub mod serve;
pub mod wire;

use defra_core::thread_bounds::MaybeSendSync;
use defra_core::RequestContext;
use identity::Did;
use schema::{CollectionSelector, CollectionVersion};

use crate::{DocRelationship, RelationshipChange};

pub use db_client::DbClient;
pub use index::CreateIndex;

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
    ) -> crate::Result<Vec<CollectionVersion>>;

    /// Go's `AddView`: a view over `query` with the shape `sdl` defines,
    /// through the lens `transform` names when it names one.
    async fn add_view(
        &self,
        context: &RequestContext,
        query: &str,
        sdl: &str,
        transform: Option<&str>,
    ) -> crate::Result<Vec<CollectionVersion>>;

    /// Go's `RefreshViews`: the materialized views `selector` picks.
    async fn refresh_views(
        &self,
        context: &RequestContext,
        selector: CollectionSelector,
    ) -> crate::Result<()>;

    /// The retention clean-up of the downsample views `names` lists, or of
    /// every one.
    async fn gc_downsample_histories(
        &self,
        context: &RequestContext,
        names: Option<Vec<String>>,
    ) -> crate::Result<()>;

    /// A block backup of `options.collections`, or of every collection when
    /// it is empty (`defra.backup.car.export`): the file's bytes as the
    /// export writes them. Every refusal comes back here, before any byte.
    #[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
    async fn export_backup(
        &self,
        context: &RequestContext,
        options: crate::backup::ExportOptions,
    ) -> crate::Result<crate::backup::BackupStream>;

    /// Whether `context` may export a block backup, decided before an export's
    /// body is read: the same decision `export_backup` makes
    /// (`defra.backup.car.access`). A caller that spools the body first asks
    /// this so a refused one writes nothing.
    #[cfg(not(target_arch = "wasm32"))]
    async fn may_export_backup(&self, context: &RequestContext) -> crate::Result<()>;

    /// Starts restoring a block backup (`defra.backup.car.import`): the
    /// caller pushes the file's bytes into the upload and finishes it. Every
    /// refusal comes back here, before any byte is read.
    #[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
    async fn import_backup(
        &self,
        context: &RequestContext,
    ) -> crate::Result<crate::backup::BackupUpload>;

    /// Backs the node's store up into its backup directory
    /// (`defra.backup.store.create`), and describes the backup, or names it
    /// when its description cannot be read.
    #[cfg(not(target_arch = "wasm32"))]
    async fn create_store_backup(
        &self,
        context: &RequestContext,
    ) -> crate::Result<crate::backup::ListedStoreBackup>;

    /// Every backup in the node's backup directory, oldest first
    /// (`defra.backup.store.list`).
    #[cfg(not(target_arch = "wasm32"))]
    async fn list_store_backups(
        &self,
        context: &RequestContext,
    ) -> crate::Result<Vec<crate::backup::ListedStoreBackup>>;

    /// Deletes every backup in the node's backup directory but the `keep`
    /// newest (`defra.backup.store.purge`).
    #[cfg(not(target_arch = "wasm32"))]
    async fn purge_store_backups(&self, context: &RequestContext, keep: usize)
        -> crate::Result<()>;

    /// Go's `HasCollection`: whether the active collection `name` exists.
    async fn has_collection(&self, context: &RequestContext, name: &str) -> crate::Result<bool>;

    /// The actions that have not completed successfully.
    async fn list_actions(
        &self,
        context: &RequestContext,
    ) -> crate::Result<Vec<defra_core::ActionExecution>>;

    /// Go's `DeleteCollectionVersions`: the versions `version_ids` name, in
    /// one batch.
    async fn delete_collection_versions(
        &self,
        context: &RequestContext,
        version_ids: Vec<String>,
    ) -> crate::Result<()>;

    /// Go's `DeleteCollections`: with `active_only`, the active head version
    /// of each collection `names` names; without it, every version.
    async fn delete_collections(
        &self,
        context: &RequestContext,
        names: Vec<String>,
        active_only: bool,
    ) -> crate::Result<()>;

    /// Prunes each document's history in the collection `name` to the
    /// collection's `@retention(maxDepth: N)`, on the worker pool; how many
    /// commits went. Refused in a transaction.
    async fn prune_history(&self, context: &RequestContext, name: &str) -> crate::Result<usize>;

    /// Go's `CreateIndex`: defines the index, in the context's transaction
    /// when it carries one.
    async fn create_index(
        &self,
        context: &RequestContext,
        request: CreateIndex<'_>,
    ) -> crate::Result<schema::IndexDescription>;

    /// Go's `GetIndexes`: the indexes of `collection`, or those of every
    /// collection, in the context's transaction when it carries one.
    async fn list_indexes(
        &self,
        context: &RequestContext,
        collection: Option<&str>,
    ) -> crate::Result<Vec<crate::index::ClientIndexListing>>;

    /// Go's `DropIndex`, in the context's transaction when it carries one.
    async fn delete_index(
        &self,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> crate::Result<()>;

    /// Go's `PrintDump`: every key and value of the store, one line each.
    async fn print_dump(&self, context: &RequestContext) -> crate::Result<Vec<String>>;

    /// Go's `AddEncryptedIndex`: an equality index on `field` of `collection`.
    async fn add_encrypted_index(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> crate::Result<()>;

    /// Go's `ListEncryptedIndexes`: the encrypted fields of `collection`.
    async fn encrypted_indexes(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> crate::Result<Vec<String>>;

    /// Go's `ListAllEncryptedIndexes`: every collection's encrypted fields, by
    /// collection name; a collection without one is left out.
    async fn all_encrypted_indexes(
        &self,
        context: &RequestContext,
    ) -> crate::Result<Vec<(String, Vec<String>)>>;

    /// Go's `DeleteEncryptedIndex`.
    async fn delete_encrypted_index(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> crate::Result<()>;

    /// The canonical bytes of the signed block `cid` and its detached
    /// signature, once the caller may read its document, so the caller can
    /// check content addressing and authorship itself. Read in the context's
    /// transaction when it has one.
    async fn signed_block_bytes(
        &self,
        context: &RequestContext,
        cid: &str,
    ) -> crate::Result<(Vec<u8>, Vec<u8>)>;

    /// Go's `VerifySignature`: the block `cid` was signed by `public_key`.
    async fn verify_block_signature(
        &self,
        context: &RequestContext,
        cid: &str,
        public_key: &str,
        key_type: crypto::KeyType,
    ) -> crate::Result<()>;

    /// Whether the node runs document ACP: without it the relationship
    /// operations below are refused with [`crate::DocAcpError::NotEnabled`].
    fn serves_document_acp(&self) -> bool;

    /// The DID that signed `token`, when `token` is a delegation the node's
    /// document ACP may act under now for that DID. `None` when it is not a
    /// delegation, or the node runs no document ACP.
    fn caller_of_delegation(&self, token: &str) -> Option<crate::Result<identity::auth::Caller>>;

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
    ) -> crate::Result<RelationshipChange>;

    /// Whether `relationship` holds exactly, as the caller sees it.
    async fn observe_doc_relationship(
        &self,
        context: &RequestContext,
        relationship: DocRelationship<'_>,
    ) -> crate::Result<bool>;

    /// Every relationship on a document, for its owner or a caller holding a
    /// relation that manages one on that resource.
    async fn list_doc_relationships(
        &self,
        context: &RequestContext,
        collection: &str,
        doc_id: &str,
    ) -> crate::Result<Vec<acp::DocumentRelationship>>;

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
    ) -> crate::Result<bool>;
}
