//! The client API: every operation a client asks a node for, as Go's
//! `client.DB` keeps them, behind one trait. HTTP, the CLI's server, the
//! embedded node's server and the P2P RPC translate their requests into these
//! calls and their errors into their own answers; none of them implements an
//! operation itself.
//!
//! Every call runs as the caller `context` names, in the transaction it
//! carries when it carries one. Errors are the core's typed errors, whose
//! texts are Go's.

mod blob_uploads;
mod db_client;

use defra_core::thread_bounds::MaybeSendSync;
use defra_core::RequestContext;
use identity::Did;
use schema::{CollectionSelector, CollectionVersion};

#[cfg(not(target_arch = "wasm32"))]
use crate::write::blob_upload::UploadProgress;
#[cfg(not(target_arch = "wasm32"))]
use crate::write::blob_writer::WrittenBlob;
use crate::{DocRelationship, RelationshipChange};

pub use crate::read::blob_reader::BlobReader;
pub use blob_uploads::BlobPart;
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

    /// Begins an upload of a `Blob` value: the upload's id and how far it got.
    #[cfg(not(target_arch = "wasm32"))]
    async fn begin_blob_upload(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
        size: u64,
    ) -> crate::Result<UploadProgress>;

    /// Takes the part of `upload` at `start` of `len` bytes, fed a chunk at a time.
    #[cfg(not(target_arch = "wasm32"))]
    async fn blob_upload_part(
        &self,
        context: &RequestContext,
        upload: &str,
        start: u64,
        len: u64,
    ) -> crate::Result<BlobPart>;

    /// How far `upload` got.
    #[cfg(not(target_arch = "wasm32"))]
    async fn blob_upload_progress(
        &self,
        context: &RequestContext,
        upload: &str,
    ) -> crate::Result<UploadProgress>;

    /// Ends `upload`, whose value is complete, and names the value written.
    #[cfg(not(target_arch = "wasm32"))]
    async fn commit_blob_upload(
        &self,
        context: &RequestContext,
        upload: &str,
    ) -> crate::Result<WrittenBlob>;

    /// Forgets `upload`; the pieces it stored are named by no document.
    #[cfg(not(target_arch = "wasm32"))]
    async fn abort_blob_upload(&self, context: &RequestContext, upload: &str) -> crate::Result<()>;

    /// Removes the Blob pieces no stored version names.
    #[cfg(not(target_arch = "wasm32"))]
    async fn sweep_pieces(
        &self,
        context: &RequestContext,
    ) -> crate::Result<crate::write::piece_sweep::SweptPieces>;

    /// Opens a writer of a value for `field` of `collection`.
    #[cfg(not(target_arch = "wasm32"))]
    async fn write_blob(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> crate::Result<crate::write::blob_stream::BlobStream>;

    /// A reader of the value `handle` names.
    #[cfg(not(target_arch = "wasm32"))]
    fn blob_reader(&self, handle: query::blob_handle::BlobHandle) -> crate::Result<BlobReader>;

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
