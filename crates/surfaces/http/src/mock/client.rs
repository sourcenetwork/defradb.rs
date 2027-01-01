//! A mock of the core's client API for testing the HTTP handlers: it records
//! every call it is made with and answers each with a fixed result.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use db::backup::{BackupError, BackupUpload};
use db::{DocRelationship, RelationshipChange, Result};
use defra_core::RequestContext;
use identity::Did;
use kovan::Atom;
use schema::{CollectionSelector, CollectionVersion};

use super::update_vec;

/// The refusal a mock gives to every blob upload call but `begin`.
fn not_found(upload: &str) -> db::Error {
    db::write::blob_upload::BlobUploadError::NotFound(upload.to_owned()).into()
}

/// The canonical block bytes [`MockClient::signed_block_bytes`] answers with.
pub const MOCK_BLOCK: &[u8] = b"canonical block";
/// The detached signature [`MockClient::signed_block_bytes`] answers with.
pub const MOCK_SIGNATURE: &[u8] = b"detached signature";

/// One call the handlers made: the operation, who asked, whether it named a
/// transaction, and its text arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockCall {
    pub operation: &'static str,
    pub identity: Option<String>,
    pub in_txn: bool,
    pub arguments: Vec<Option<String>>,
}

/// A mock of [`db::Client`].
#[derive(Debug)]
pub struct MockClient {
    calls: Atom<Vec<MockCall>>,
    refreshes: Atom<Vec<CollectionSelector>>,
    /// The file an export answers with, the last import's once one ran.
    backup: Arc<Atom<Vec<u8>>>,
    document_acp: bool,
    allowed: bool,
    added: AtomicUsize,
    /// Whether the node holds any collection an export names.
    collections: bool,
    /// Where a store backup create or purge waits, once one is set.
    store_backup_gate: Option<StoreBackupGate>,
}

/// A store backup create or purge sets `entered`, then waits for `release`:
/// a backup as long as a test needs.
#[derive(Debug, Clone)]
pub struct StoreBackupGate {
    pub entered: Arc<regolith::sync::Event>,
    pub release: Arc<regolith::sync::Event>,
}

impl Default for MockClient {
    fn default() -> Self {
        Self::new()
    }
}

impl MockClient {
    /// A client with document ACP, allowing every document access check,
    /// whose backup holds one user.
    pub fn new() -> Self {
        Self {
            calls: Atom::new(Vec::new()),
            refreshes: Atom::new(Vec::new()),
            backup: Arc::new(Atom::new(b"backup".to_vec())),
            document_acp: true,
            allowed: true,
            added: AtomicUsize::new(0),
            collections: true,
            store_backup_gate: None,
        }
    }

    /// This client on a node holding no collection: an export that names one
    /// is refused.
    pub fn without_collections(mut self) -> Self {
        self.collections = false;
        self
    }

    /// This client's store backup creates and purges waiting at `gate`.
    pub fn with_store_backup_gate(mut self, gate: StoreBackupGate) -> Self {
        self.store_backup_gate = Some(gate);
        self
    }

    /// This client on a node without document ACP.
    pub fn without_document_acp(mut self) -> Self {
        self.document_acp = false;
        self
    }

    /// This client answering every document access check with `allowed`.
    pub fn with_allowed(mut self, allowed: bool) -> Self {
        self.allowed = allowed;
        self
    }

    /// Every call made so far, in order.
    pub fn calls(&self) -> Vec<MockCall> {
        self.calls.load_clone()
    }

    /// The calls made so far to `operation`, in order.
    pub fn calls_to(&self, operation: &str) -> Vec<MockCall> {
        self.calls()
            .into_iter()
            .filter(|call| call.operation == operation)
            .collect()
    }

    /// The selectors of every view refresh asked for, in order.
    pub fn refreshes(&self) -> Vec<CollectionSelector> {
        self.refreshes.load_clone()
    }

    /// How many relationship additions were asked for.
    pub fn add_count(&self) -> usize {
        self.added.load(Ordering::Relaxed)
    }

    async fn hold_store_backup(&self) {
        if let Some(gate) = &self.store_backup_gate {
            gate.entered.set();
            gate.release.wait().await;
        }
    }

    fn record(
        &self,
        operation: &'static str,
        context: &RequestContext,
        arguments: &[Option<&str>],
    ) {
        let call = MockCall {
            operation,
            identity: context.identity().map(str::to_owned),
            in_txn: context.txn().is_some(),
            arguments: arguments
                .iter()
                .map(|argument| argument.map(str::to_owned))
                .collect(),
        };
        update_vec(&self.calls, |calls| calls.push(call.clone()));
    }
}

#[async_trait]
impl db::Client for MockClient {
    async fn add_collection(
        &self,
        context: &RequestContext,
        sdl: &str,
        _if_exists: schema::IfExists,
    ) -> Result<Vec<CollectionVersion>> {
        self.record("add_collection", context, &[Some(sdl)]);
        Ok(Vec::new())
    }

    async fn add_view(
        &self,
        context: &RequestContext,
        query: &str,
        sdl: &str,
        transform: Option<&str>,
    ) -> Result<Vec<CollectionVersion>> {
        self.record("add_view", context, &[Some(query), Some(sdl), transform]);
        Ok(Vec::new())
    }

    async fn refresh_views(
        &self,
        context: &RequestContext,
        selector: CollectionSelector,
    ) -> Result<()> {
        self.record("refresh_views", context, &[]);
        update_vec(&self.refreshes, |refreshes| {
            refreshes.push(selector.clone())
        });
        Ok(())
    }

    async fn gc_downsample_histories(
        &self,
        context: &RequestContext,
        names: Option<Vec<String>>,
    ) -> Result<()> {
        let names = names.unwrap_or_default();
        let names: Vec<_> = names.iter().map(|name| Some(name.as_str())).collect();
        self.record("gc_downsample_histories", context, &names);
        Ok(())
    }

    async fn may_export_backup(&self, context: &RequestContext) -> Result<()> {
        self.record("may_export_backup", context, &[]);
        Ok(())
    }

    async fn export_backup(
        &self,
        context: &RequestContext,
        options: db::backup::ExportOptions,
    ) -> Result<db::backup::BackupStream> {
        let names: Vec<_> = options
            .collections
            .iter()
            .map(|name| Some(name.as_str()))
            .collect();
        self.record("export_backup", context, &names);
        if let (false, Some(name)) = (self.collections, options.collections.first()) {
            return Err(BackupError::CollectionNotFound(name.clone()).into());
        }
        Ok(db::backup::BackupStream::from_bytes(
            self.backup.load_clone(),
        ))
    }

    /// Keeps the file the caller sends as the backup an export answers with.
    async fn import_backup(&self, context: &RequestContext) -> Result<BackupUpload> {
        self.record("import_backup", context, &[]);
        let backup = Arc::clone(&self.backup);
        Ok(BackupUpload::gathering(move |file| {
            backup.store(file);
            Ok(())
        }))
    }

    async fn begin_blob_upload(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
        size: u64,
    ) -> Result<db::write::blob_upload::UploadProgress> {
        let declared = size.to_string();
        self.record(
            "begin_blob_upload",
            context,
            &[Some(collection), Some(field), Some(&declared)],
        );
        Ok(db::write::blob_upload::UploadProgress {
            upload: "mock".to_owned(),
            received: 0,
            size,
        })
    }

    async fn blob_upload_part(
        &self,
        context: &RequestContext,
        upload: &str,
        start: u64,
        len: u64,
    ) -> Result<db::BlobPart> {
        let (start, len) = (start.to_string(), len.to_string());
        self.record(
            "blob_upload_part",
            context,
            &[Some(upload), Some(&start), Some(&len)],
        );
        Err(not_found(upload))
    }

    async fn blob_upload_progress(
        &self,
        context: &RequestContext,
        upload: &str,
    ) -> Result<db::write::blob_upload::UploadProgress> {
        self.record("blob_upload_progress", context, &[Some(upload)]);
        Err(not_found(upload))
    }

    async fn commit_blob_upload(
        &self,
        context: &RequestContext,
        upload: &str,
    ) -> Result<db::write::blob_writer::WrittenBlob> {
        self.record("commit_blob_upload", context, &[Some(upload)]);
        Err(not_found(upload))
    }

    async fn abort_blob_upload(&self, context: &RequestContext, upload: &str) -> Result<()> {
        self.record("abort_blob_upload", context, &[Some(upload)]);
        Err(not_found(upload))
    }

    async fn sweep_pieces(
        &self,
        context: &RequestContext,
    ) -> Result<db::write::piece_sweep::SweptPieces> {
        self.record("sweep_pieces", context, &[]);
        self.hold_store_backup().await;
        Ok(db::write::piece_sweep::SweptPieces::default())
    }

    async fn write_blob(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<db::write::blob_stream::BlobStream> {
        self.record("write_blob", context, &[Some(collection), Some(field)]);
        Err(not_found(collection))
    }

    fn blob_reader(&self, handle: query::blob_handle::BlobHandle) -> Result<db::BlobReader> {
        self.record(
            "blob_reader",
            &RequestContext::ambient(),
            &[Some(&handle.doc_id), Some(&handle.field)],
        );
        Err(not_found(&handle.doc_id))
    }

    async fn create_store_backup(
        &self,
        context: &RequestContext,
    ) -> Result<db::backup::ListedStoreBackup> {
        self.record("create_store_backup", context, &[]);
        self.hold_store_backup().await;
        Ok(db::backup::ListedStoreBackup::Readable(
            db::backup::StoreBackup {
                id: 1,
                created_at: 0,
                files: 0,
                bytes: 0,
            },
        ))
    }

    async fn list_store_backups(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<db::backup::ListedStoreBackup>> {
        self.record("list_store_backups", context, &[]);
        Ok(Vec::new())
    }

    async fn purge_store_backups(&self, context: &RequestContext, _keep: usize) -> Result<()> {
        self.record("purge_store_backups", context, &[]);
        self.hold_store_backup().await;
        Ok(())
    }

    async fn print_dump(&self, context: &RequestContext) -> Result<Vec<String>> {
        self.record("print_dump", context, &[]);
        Ok(Vec::new())
    }

    async fn add_encrypted_index(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        self.record(
            "add_encrypted_index",
            context,
            &[Some(collection), Some(field)],
        );
        Ok(())
    }

    async fn encrypted_indexes(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> Result<Vec<String>> {
        self.record("encrypted_indexes", context, &[Some(collection)]);
        Ok(Vec::new())
    }

    async fn all_encrypted_indexes(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<(String, Vec<String>)>> {
        self.record("all_encrypted_indexes", context, &[]);
        Ok(Vec::new())
    }

    async fn delete_encrypted_index(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        self.record(
            "delete_encrypted_index",
            context,
            &[Some(collection), Some(field)],
        );
        Ok(())
    }

    async fn signed_block_bytes(
        &self,
        context: &RequestContext,
        cid: &str,
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        self.record("signed_block_bytes", context, &[Some(cid)]);
        Ok((MOCK_BLOCK.to_vec(), MOCK_SIGNATURE.to_vec()))
    }

    async fn verify_block_signature(
        &self,
        context: &RequestContext,
        cid: &str,
        public_key: &str,
        _key_type: crypto::KeyType,
    ) -> Result<()> {
        self.record(
            "verify_block_signature",
            context,
            &[Some(cid), Some(public_key)],
        );
        Ok(())
    }

    fn serves_document_acp(&self) -> bool {
        self.document_acp
    }

    fn caller_of_delegation(&self, _token: &str) -> Option<Result<identity::auth::Caller>> {
        None
    }

    fn relationships_in_transactions(&self) -> bool {
        false
    }

    /// Answers as a new relationship added, or as one found and deleted.
    async fn change_doc_relationship(
        &self,
        context: &RequestContext,
        relationship: DocRelationship<'_>,
        delete: bool,
    ) -> Result<RelationshipChange> {
        let operation = if delete {
            "delete_doc_relationship"
        } else {
            self.added.fetch_add(1, Ordering::Relaxed);
            "add_doc_relationship"
        };
        self.record(
            operation,
            context,
            &[
                Some(relationship.collection),
                Some(relationship.doc_id),
                Some(relationship.relation),
                Some(relationship.target),
            ],
        );
        Ok(RelationshipChange::Applied { existed: delete })
    }

    async fn observe_doc_relationship(
        &self,
        context: &RequestContext,
        relationship: DocRelationship<'_>,
    ) -> Result<bool> {
        self.record(
            "observe_doc_relationship",
            context,
            &[Some(relationship.target)],
        );
        Ok(self.allowed)
    }

    async fn list_doc_relationships(
        &self,
        context: &RequestContext,
        collection: &str,
        doc_id: &str,
    ) -> Result<Vec<acp::DocumentRelationship>> {
        self.record(
            "list_doc_relationships",
            context,
            &[Some(collection), Some(doc_id)],
        );
        Ok(Vec::new())
    }

    async fn check_doc_access(
        &self,
        context: &RequestContext,
        actor: &Did,
        _permission: acp::DocumentPermission,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        self.record(
            "check_doc_access",
            context,
            &[
                Some(actor.as_str()),
                Some(policy_id),
                Some(resource_name),
                Some(doc_id),
            ],
        );
        Ok(self.allowed)
    }
}
