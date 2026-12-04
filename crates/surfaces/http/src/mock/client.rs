//! A mock of the core's client API for testing the HTTP handlers: it records
//! every call it is made with and answers each with a fixed result.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use db::backup::{BackupError, ImportHost, ImportStats};
use db::block::BlockError;
use db::{
    AddCollectionError, DocAcpError, DocRelationship, EncryptedIndexError, RelationshipChange,
    ViewError,
};
use defra_core::RequestContext;
use identity::Did;
use kovan::Atom;
use query::QueryRequest;
use schema::{CollectionSelector, CollectionVersion};

use super::update_vec;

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
    backup: Atom<String>,
    document_acp: bool,
    allowed: bool,
    added: AtomicUsize,
    imported_on_worker: AtomicBool,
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
            backup: Atom::new(r#"{"Users": [{"_docID": "bae-123", "name": "Alice"}]}"#.into()),
            document_acp: true,
            allowed: true,
            added: AtomicUsize::new(0),
            imported_on_worker: AtomicBool::new(false),
        }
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

    /// Whether the last import ran on a database worker.
    pub fn imported_on_worker(&self) -> bool {
        self.imported_on_worker.load(Ordering::SeqCst)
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

/// The JSON `data` holds, pretty when asked.
fn exported(data: String, pretty: bool) -> Result<String, BackupError> {
    if !pretty {
        return Ok(data);
    }
    let parsed: serde_json::Value = serde_json::from_str(&data)
        .map_err(|error| BackupError::Export(format!("invalid JSON: {error}")))?;
    serde_json::to_string_pretty(&parsed)
        .map_err(|error| BackupError::Export(format!("failed to serialize: {error}")))
}

#[async_trait]
impl db::Client for MockClient {
    async fn add_collection(
        &self,
        context: &RequestContext,
        sdl: &str,
        _if_exists: schema::IfExists,
    ) -> Result<Vec<CollectionVersion>, AddCollectionError> {
        self.record("add_collection", context, &[Some(sdl)]);
        Ok(Vec::new())
    }

    async fn add_view(
        &self,
        context: &RequestContext,
        query: &str,
        sdl: &str,
        transform: Option<&str>,
    ) -> Result<Vec<CollectionVersion>, ViewError> {
        self.record("add_view", context, &[Some(query), Some(sdl), transform]);
        Ok(Vec::new())
    }

    async fn refresh_views(
        &self,
        context: &RequestContext,
        selector: CollectionSelector,
    ) -> Result<(), ViewError> {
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
    ) -> Result<(), ViewError> {
        let names = names.unwrap_or_default();
        let names: Vec<_> = names.iter().map(|name| Some(name.as_str())).collect();
        self.record("gc_downsample_histories", context, &names);
        Ok(())
    }

    async fn export_backup(
        &self,
        context: &RequestContext,
        collections: &[String],
        pretty: bool,
    ) -> Result<String, BackupError> {
        let names: Vec<_> = collections.iter().map(|name| Some(name.as_str())).collect();
        self.record("export_backup", context, &names);
        exported(self.backup.load_clone(), pretty)
    }

    /// Validates `data`, sends one write through `host` and keeps `data` as
    /// the backup.
    async fn import_backup(
        &self,
        context: &RequestContext,
        host: &dyn ImportHost,
        data: &str,
    ) -> Result<ImportStats, BackupError> {
        self.record("import_backup", context, &[]);
        self.imported_on_worker
            .store(workers::on_worker(), Ordering::SeqCst);
        let parsed: serde_json::Value = serde_json::from_str(data)
            .map_err(|error| BackupError::Import(format!("invalid JSON: {error}")))?;
        host.run(QueryRequest::new("{ users { name } }")).await;
        let mut stats = ImportStats::default();
        for (collection, documents) in parsed.as_object().into_iter().flatten() {
            stats.collections_affected.push(collection.clone());
            stats.documents_imported += documents.as_array().map_or(0, Vec::len) as u64;
        }
        self.backup.store(data.to_owned());
        Ok(stats)
    }

    async fn print_dump(&self, context: &RequestContext) -> Result<Vec<String>, BackupError> {
        self.record("print_dump", context, &[]);
        Ok(Vec::new())
    }

    async fn add_encrypted_index(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<(), EncryptedIndexError> {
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
    ) -> Result<Vec<String>, EncryptedIndexError> {
        self.record("encrypted_indexes", context, &[Some(collection)]);
        Ok(Vec::new())
    }

    async fn all_encrypted_indexes(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<(String, Vec<String>)>, EncryptedIndexError> {
        self.record("all_encrypted_indexes", context, &[]);
        Ok(Vec::new())
    }

    async fn delete_encrypted_index(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<(), EncryptedIndexError> {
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
    ) -> Result<(Vec<u8>, Vec<u8>), BlockError> {
        self.record("signed_block_bytes", context, &[Some(cid)]);
        Ok((MOCK_BLOCK.to_vec(), MOCK_SIGNATURE.to_vec()))
    }

    async fn verify_block_signature(
        &self,
        context: &RequestContext,
        cid: &str,
        public_key: &str,
        _key_type: crypto::KeyType,
    ) -> Result<(), BlockError> {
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

    fn caller_of_delegation(
        &self,
        _token: &str,
    ) -> Option<Result<acp::AuthenticatedCaller, String>> {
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
    ) -> Result<RelationshipChange, DocAcpError> {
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
    ) -> Result<bool, DocAcpError> {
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
    ) -> Result<Vec<acp::DocumentRelationship>, DocAcpError> {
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
    ) -> Result<bool, DocAcpError> {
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
