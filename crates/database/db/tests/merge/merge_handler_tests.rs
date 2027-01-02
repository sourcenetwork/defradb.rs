use crate::common::arrivals::arrivals_page;
use async_trait::async_trait;
use blockstore::Blockstore as _;
use blockstore::DefraBlockstore;
use cid::Cid;
use crypto::PrivateKey as _;
use db::collection::Collection;
use db::database::DB;
use db::merge::merge_handler::hook::CompositeMergeHook;
use db::merge::merge_handler::hook::CompositePostCommitAction;
use db::merge::merge_handler::*;
use db::DbTransactionRegistry;
use db::IndexManager;
use defra_core::block::Block;
use defra_core::block::CollectionDefinitionDeltaPayload;
use defra_core::block::CollectionDeltaPayload;
use defra_core::block::CompositeDeltaPayload;
use defra_core::block::CounterDeltaPayload;
use defra_core::block::CrdtDelta;
use defra_core::block::DAGLink;
use defra_core::block::Encryption;
use defra_core::block::LwwDeltaPayload;
use defra_core::block::SetDeltaPayload;
use defra_core::block::Signature;
use defra_core::block::SignatureHeader;
use defra_core::block::SignatureType;
use defra_core::block::TextDeltaPayload;
use defra_core::merge::BlockMetadata;
use defra_core::merge::ExplicitReplayAuthorization;
use defra_core::merge::MergeBlock;
use defra_core::merge::MergeErrorDisposition;
use defra_core::merge::MergeHandler;
use defra_core::merge::MergeOutcome;
use document::DocID;
use document::Document;
use document::NormalValue;
use events::Bus;
use events::ChannelBus;
use events::EventName;
use futures::StreamExt;
use lens::{
    LensConfig, LensDoc, LensDocResultStream, LensDocStream, LensModule, MemoryTransformStore,
    TransformId, TransformStore,
};
use query::txn::TransactionRegistry;
use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};
use schema::CollectionVersion;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use storage::corekv::Key;
use storage::index::IndexIterator;
use storage::keys::systemstore::CollectionID;
use storage::RegolithStore;
use workers::timeout;

struct CountingBlockstore<B> {
    inner: Arc<B>,
    gets: AtomicUsize,
}

impl<B> CountingBlockstore<B> {
    fn new(inner: Arc<B>) -> Self {
        Self {
            inner,
            gets: AtomicUsize::new(0),
        }
    }

    fn get_count(&self) -> usize {
        self.gets.load(Ordering::Relaxed)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<B> blockstore::Blockstore for CountingBlockstore<B>
where
    B: blockstore::Blockstore,
{
    async fn get(&self, cid: &Cid) -> blockstore::Result<Option<bytes::Bytes>> {
        self.gets.fetch_add(1, Ordering::Relaxed);
        self.inner.get(cid).await
    }

    async fn put(&self, cid: &Cid, data: &[u8]) -> blockstore::Result<()> {
        self.inner.put(cid, data).await
    }

    async fn put_many(&self, blocks: &[(&Cid, &[u8])]) -> blockstore::Result<()> {
        self.inner.put_many(blocks).await
    }

    async fn has(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.has(cid).await
    }

    async fn delete(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.delete(cid).await
    }

    async fn get_size(&self, cid: &Cid) -> blockstore::Result<Option<usize>> {
        self.inner.get_size(cid).await
    }

    async fn all_cids(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.all_cids().await
    }

    fn hash_on_read(&self, enabled: bool) {
        self.inner.hash_on_read(enabled);
    }

    async fn is_merged(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.is_merged(cid).await
    }

    async fn mark_as_merged(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.mark_as_merged(cid).await
    }

    async fn mark_batch_as_merged(&self, cids: &[Cid]) -> blockstore::Result<()> {
        self.inner.mark_batch_as_merged(cids).await
    }

    async fn get_unmerged(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.get_unmerged().await
    }
}

async fn register_test_block_owner(
    handler: &DbMergeHandler,
    collection_short_id: u32,
    doc_id: &str,
    cid: &Cid,
) {
    let txn = handler.db().new_txn(false).await.unwrap();
    {
        let systemstore = txn.systemstore().unwrap();
        handler
            .db()
            .resolve_or_allocate_doc_short_id(&systemstore, collection_short_id, doc_id)
            .await
            .unwrap();
        db::docid::map::set_block_doc_id_mapping(&systemstore, &cid.to_string(), doc_id)
            .await
            .unwrap();
    }
    txn.force_commit().await.unwrap();
}

/// Create a document locally through the genesis-CID identity flow:
/// blocks first (derives the DocID), then mappings, then the blob.
pub(super) async fn create_doc_locally(
    handler: &DbMergeHandler,
    collection: &Collection,
    doc: &mut Document,
) -> (DocID, u64, db::block::builder::BlockResult) {
    let txn = handler.db().new_txn(false).await.unwrap();
    let output = {
        let datastore = txn.datastore().unwrap();
        let headstore = txn.headstore().unwrap();
        let raw_blockstore = txn.blockstore().unwrap();
        let systemstore = txn.systemstore().unwrap();
        let short_id = handler.db().next_doc_short_id().await.unwrap();
        let identity = db::block::builder::DocRef::new(collection.resolved_root_id(), short_id);
        let result = db::block::builder::write_document_blocks(
            &raw_blockstore,
            &headstore,
            doc,
            collection.schema(),
            identity,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        db::docid::map::set_doc_id_mapping(
            &systemstore,
            collection.resolved_root_id(),
            short_id,
            &result.doc_id,
        )
        .await
        .unwrap();
        db::docid::map::set_block_doc_id_mapping(
            &systemstore,
            &result.cid.to_string(),
            &result.doc_id,
        )
        .await
        .unwrap();
        for field_cid in &result.field_cids {
            db::docid::map::set_block_doc_id_mapping(
                &systemstore,
                &field_cid.to_string(),
                &result.doc_id,
            )
            .await
            .unwrap();
        }
        let doc_id = DocID::from_string(&result.doc_id).unwrap();
        doc.set_id(doc_id.clone());
        collection
            .save_with_datastore(&datastore, doc, short_id)
            .await
            .unwrap();
        (doc_id, short_id, result)
    };
    txn.force_commit().await.unwrap();
    output
}

fn make_handler() -> (DbMergeHandler, Arc<DefraBlockstore>) {
    let store = RegolithStore::in_memory().unwrap();
    let store_arc = Arc::new(store);
    let db = Arc::new(DB::from_arc(store_arc.clone()).unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store_arc, false));
    let handler = DbMergeHandler::new(db, blockstore.clone());
    (handler, blockstore)
}

pub(super) const USERS_SDL: &str = "type Users { name: String age: Int }";
pub(super) const COUNTERS_SDL: &str = r#"type Counters { score: Int @crdt(type: "pncounter") }"#;
pub(super) const SESSIONS_SDL: &str = r#"type Sessions {
    name: String
    session_id: String @index(name: "idx_session_id_unique", unique: true)
}"#;
const AGENTDOCS_SDL: &str = "type AgentDocs { agent_did: String @immutable body: String }";

pub(super) fn users_collection() -> CollectionVersion {
    crate::common::schema::parsed(USERS_SDL)
}

pub(super) fn users_version_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| users_collection().version_id);
    &ID
}

pub(super) fn users_collection_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| users_collection().collection_id);
    &ID
}

pub(super) fn counters_collection() -> CollectionVersion {
    crate::common::schema::parsed(COUNTERS_SDL)
}

fn counters_version_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| counters_collection().version_id);
    &ID
}

fn counters_collection_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| counters_collection().collection_id);
    &ID
}

pub(super) fn sessions_collection() -> CollectionVersion {
    crate::common::schema::parsed(SESSIONS_SDL)
}

fn sessions_collection_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| sessions_collection().collection_id);
    &ID
}

fn agentdocs_collection() -> CollectionVersion {
    crate::common::schema::parsed(AGENTDOCS_SDL)
}

fn agentdocs_version_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| agentdocs_collection().version_id);
    &ID
}

fn agentdocs_collection_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| agentdocs_collection().collection_id);
    &ID
}

pub(super) async fn make_handler_with_schema_and_bus(
) -> (DbMergeHandler, Arc<DefraBlockstore>, Arc<ChannelBus>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let bus = Arc::new(ChannelBus::new());

    let mut db = DB::from_arc(store.clone()).unwrap();
    db.set_event_bus(bus.clone());
    let db = Arc::new(db);

    db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
        .await
        .unwrap();

    let blockstore = Arc::new(DefraBlockstore::new(store, false));
    let handler = DbMergeHandler::new(db, blockstore.clone());
    (handler, blockstore, bus)
}

async fn make_counting_handler_with_schema() -> (
    DbMergeHandler,
    Arc<DefraBlockstore>,
    Arc<CountingBlockstore<DefraBlockstore>>,
) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
        .await
        .unwrap();

    let inner = Arc::new(DefraBlockstore::new(store, false));
    let blockstore = Arc::new(CountingBlockstore::new(inner.clone()));
    let handler = DbMergeHandler::new(db, blockstore.clone());
    (handler, inner, blockstore)
}

async fn make_handler_with_counter_schema() -> (DbMergeHandler, Arc<DefraBlockstore>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());

    db.add_collection(&defra_core::RequestContext::ambient(), COUNTERS_SDL)
        .await
        .unwrap();

    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let handler = DbMergeHandler::new(db, blockstore.clone());
    (handler, blockstore)
}

struct FailingPostCommitAction;

#[async_trait]
impl CompositePostCommitAction for FailingPostCommitAction {
    async fn run(self: Box<Self>) -> db::Result<()> {
        self.run_merge().await.map_err(db::Error::from)
    }
}
impl FailingPostCommitAction {
    pub(crate) async fn run_merge(self: Box<Self>) -> Result<(), MergeError> {
        Err(MergeError::MergeFailed(
            "test post-commit failure".to_string(),
        ))
    }
}

struct FailingCompositeHook;

#[async_trait]
impl CompositeMergeHook for FailingCompositeHook {
    fn post_commit_action(
        &self,
        _doc_id: &str,
        _collection: &CollectionVersion,
        _metadata: &BlockMetadata<'_>,
        _relationships: Vec<acp::DerivedRelationship>,
    ) -> Option<Box<dyn CompositePostCommitAction>> {
        Some(Box::new(FailingPostCommitAction))
    }
}

pub(super) async fn build_merge_block(
    blockstore: &Arc<DefraBlockstore>,
    name: &str,
    age: i64,
) -> MergeBlock {
    let mut doc = Document::new(users_collection());
    doc.set("name", NormalValue::String(name.to_string()))
        .unwrap();
    doc.set("age", NormalValue::Int(age)).unwrap();

    let result = db::block::builder::build_blocks_from_document(
        &storage::Crdts::default(),
        &doc,
        &users_collection(),
        blockstore,
    )
    .await
    .unwrap();

    MergeBlock {
        cid: result.cid,
        block_data: result.block,
        doc_id: result.doc_id,
        collection_id: users_collection_id().to_string(),
        creator: "did:key:z6MkrBatchMergeTest".to_string(),
        sender_peer: Some("peer1".to_string()),
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
        verified_creator: None,
    }
}

fn composite_merge_block(cid: Cid, block: &Block, doc_id: &str) -> MergeBlock {
    MergeBlock {
        cid,
        block_data: bytes::Bytes::from(block.to_dag_cbor().unwrap()),
        doc_id: doc_id.to_string(),
        collection_id: users_collection_id().to_string(),
        creator: "did:key:z6MkrBatchIdentityTest".to_string(),
        sender_peer: Some("peer1".to_string()),
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
        verified_creator: None,
    }
}

fn make_lww_block(signature_cid: Option<Cid>) -> Block {
    let payload = LwwDeltaPayload {
        field_name: "name".to_string(),
        collection_version_id: users_version_id().to_string(),
        priority: 1,
        data: b"hello".to_vec(),
    };
    Block {
        delta: CrdtDelta::Lww(payload),
        heads: None,
        links: None,
        encryption: None,
        signature: signature_cid,
        no_owner: false,
    }
}

#[test]
fn test_merge_handler_creation() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let store_arc = Arc::new(store);
        let db = Arc::new(DB::from_arc(store_arc.clone()).unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store_arc, false));
        let _handler = DbMergeHandler::new(db, blockstore);
    })
    .unwrap()
}

#[test]
fn verify_unsigned_block_returns_none() {
    workers::block_on(async {
        let (handler, _bs) = make_handler();
        let block = make_lww_block(None);
        let cid = block.generate_cid().unwrap();
        let block_data = block.to_dag_cbor().unwrap();

        let result = handler
            .verify_block_signature(&cid, &block, &block_data)
            .await;
        assert!(result.is_ok());
        assert!(
            result.unwrap().is_none(),
            "unsigned block should return None"
        );
    })
    .unwrap()
}

/// Helper: sign a block with an Ed25519 key, store signature in blockstore.
/// Returns (private_key, hex_pubkey, did).
async fn sign_block_ed25519(
    block: &mut Block,
    blockstore: &DefraBlockstore,
) -> (crypto::Ed25519PrivateKey, String, String) {
    let private_key = crypto::generate_ed25519().unwrap();
    let public_key = private_key.public_key();
    let did = public_key.did().unwrap();
    // Identity in signature header is hex-encoded public key (matches Go)
    let pub_hex = hex::encode(public_key.raw());

    let signed_bytes = block.to_dag_cbor().unwrap();
    let sig_value = private_key.sign(&signed_bytes).unwrap();

    let sig_block = Signature::new(
        SignatureHeader::new(SignatureType::EdDSA, pub_hex.as_bytes().to_vec()),
        sig_value,
    );
    let sig_data = sig_block.to_dag_cbor().unwrap();
    let sig_cid = sig_block.generate_cid().unwrap();
    blockstore.put(&sig_cid, &sig_data).await.unwrap();
    block.signature = Some(sig_cid);

    (private_key, pub_hex, did)
}

#[test]
fn verify_valid_ed25519_signature_returns_did() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();

        let mut block = make_lww_block(None);
        let (_priv_key, _pub_hex, did) = sign_block_ed25519(&mut block, &blockstore).await;

        let cid = block.generate_cid().unwrap();
        let block_data = block.to_dag_cbor().unwrap();

        let result = handler
            .verify_block_signature(&cid, &block, &block_data)
            .await;
        let verified_identity = result.expect("valid signature should succeed");
        assert_eq!(
            verified_identity.as_deref(),
            Some(did.as_str()),
            "should return the signer's DID"
        );
        assert!(
            verified_identity.unwrap().starts_with("did:key:"),
            "verified identity should be a DID"
        );
    })
    .unwrap()
}

#[test]
fn recover_block_metadata_extracts_signed_lww_metadata() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();

        let mut block = make_lww_block(None);
        let (_priv_key, _pub_hex, did) = sign_block_ed25519(&mut block, &blockstore).await;
        let cid = block.generate_cid().unwrap();
        let block_data = block.to_dag_cbor().unwrap();
        register_test_block_owner(&handler, 1, "doc1", &cid).await;

        let metadata = handler
            .recover_block_metadata(&cid, &block_data)
            .await
            .unwrap()
            .expect("signed document block should recover metadata");

        assert_eq!(metadata.doc_id, "doc1");
        assert_eq!(metadata.collection_id, users_version_id().to_string());
        assert_eq!(metadata.creator, did);
        assert_eq!(metadata.verified_creator.as_deref(), Some(did.as_str()));
    })
    .unwrap()
}

#[test]
fn recover_block_metadata_refuses_unsigned_blocks() {
    workers::block_on(async {
        let (handler, _blockstore) = make_handler();

        let block = make_lww_block(None);
        let cid = block.generate_cid().unwrap();
        let block_data = block.to_dag_cbor().unwrap();

        let metadata = handler
            .recover_block_metadata(&cid, &block_data)
            .await
            .unwrap();

        assert!(
            metadata.is_none(),
            "recovery metadata must include a verifiable creator"
        );
    })
    .unwrap()
}

#[test]
fn validate_explicit_replay_authorization_checks_collection_and_creator() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();

        let mut block = make_lww_block(None);
        let (_priv_key, _pub_hex, did) = sign_block_ed25519(&mut block, &blockstore).await;
        let cid = block.generate_cid().unwrap();
        let block_data = block.to_dag_cbor().unwrap();
        let mut merge_block = MergeBlock {
            cid,
            block_data: bytes::Bytes::from(block_data),
            doc_id: "doc1".to_string(),
            collection_id: users_version_id().to_string(),
            creator: did.clone(),
            sender_peer: Some("source-peer".to_string()),
            is_explicit_replicator: true,
            explicit_replay_authorization: None,
            verified_creator: None,
        };
        let valid_authorization = ExplicitReplayAuthorization {
            source_peer_id: "source-peer".to_string(),
            target_peer_id: "target-peer".to_string(),
            collection_id: users_version_id().to_string(),
            authorizer_did: did.clone(),
            expires_at: u64::MAX,
            capability: None,
        };

        handler
            .validate_authorization(Some(&valid_authorization), &merge_block)
            .await
            .expect("matching explicit replay authorization should validate");

        let wrong_creator = ExplicitReplayAuthorization {
            authorizer_did: "did:key:z6MkWrongCreator".to_string(),
            ..valid_authorization.clone()
        };
        let error = handler
            .validate_authorization(Some(&wrong_creator), &merge_block)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("does not match block creator"));
        assert_eq!(
            handler.error_disposition(&error),
            MergeErrorDisposition::Terminal
        );

        merge_block.collection_id = "other-collection".to_string();
        let error = handler
            .validate_authorization(Some(&valid_authorization), &merge_block)
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("does not match block collection"));
        assert_eq!(
            handler.error_disposition(&error),
            MergeErrorDisposition::Terminal
        );
    })
    .unwrap()
}

#[test]
fn malformed_block_is_a_terminal_merge_rejection() {
    workers::block_on(async {
        let (handler, _blockstore) = make_handler();
        let cid = make_lww_block(None).generate_cid().unwrap();

        let outcome = handler
            .handle_block(
                &cid,
                b"not dag-cbor",
                BlockMetadata::normal(
                    "doc1",
                    users_collection_id(),
                    "creator",
                    Some("peer1"),
                    true,
                ),
            )
            .await
            .expect("malformed content should be classified, not retried");

        assert!(matches!(outcome, MergeOutcome::Rejected { .. }));
    })
    .unwrap()
}

#[test]
fn verify_tampered_block_returns_error() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();

        // Sign the original block
        let mut original_block = make_lww_block(None);
        sign_block_ed25519(&mut original_block, &blockstore).await;
        let sig_cid = original_block.signature.unwrap();

        // Create a DIFFERENT block (tampered) but attach the same signature
        let tampered_payload = LwwDeltaPayload {
            field_name: "name".to_string(),
            collection_version_id: users_version_id().to_string(),
            priority: 1,
            data: b"TAMPERED".to_vec(),
        };
        let tampered_block = Block {
            delta: CrdtDelta::Lww(tampered_payload),
            heads: None,
            links: None,
            encryption: None,
            signature: Some(sig_cid),
            no_owner: false,
        };
        let cid = tampered_block.generate_cid().unwrap();
        let block_data = tampered_block.to_dag_cbor().unwrap();

        let result = handler
            .verify_block_signature(&cid, &tampered_block, &block_data)
            .await;
        assert!(result.is_err(), "tampered block should be rejected");
        assert!(
            matches!(
                MergeError::from(result.unwrap_err()),
                MergeError::SignatureVerificationFailed { .. }
            ),
            "expected SignatureVerificationFailed"
        );

        let outcome = handler
            .handle_block(
                &cid,
                &block_data,
                BlockMetadata::normal("doc1", users_collection_id(), "creator", None, false),
            )
            .await
            .expect("a deterministic signature failure is a merge outcome, not a retry error");
        assert!(
            matches!(outcome, MergeOutcome::Rejected { .. }),
            "tampered blocks must flow to pending-DAG quarantine"
        );
    })
    .unwrap()
}

#[test]
fn verify_missing_signature_block_returns_error() {
    workers::block_on(async {
        let (handler, _bs) = make_handler();

        // Create a block that references a signature CID that doesn't exist
        let fake_sig_cid = defra_core::block::generate_cid_from_bytes(b"nonexistent").unwrap();
        let block = make_lww_block(Some(fake_sig_cid));
        let cid = block.generate_cid().unwrap();
        let block_data = block.to_dag_cbor().unwrap();

        let result = handler
            .verify_block_signature(&cid, &block, &block_data)
            .await;
        assert!(
            result.is_err(),
            "missing signature block should be rejected"
        );
        assert!(matches!(
            MergeError::from(result.unwrap_err()),
            MergeError::SignatureVerificationFailed { .. }
        ));
    })
    .unwrap()
}

#[test]
fn verify_corrupt_signature_block_returns_error() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();

        // Store garbage data as a "signature block"
        let garbage_cid = defra_core::block::generate_cid_from_bytes(b"garbage").unwrap();
        blockstore
            .put(&garbage_cid, b"not-valid-dag-cbor")
            .await
            .unwrap();

        let block = make_lww_block(Some(garbage_cid));
        let cid = block.generate_cid().unwrap();
        let block_data = block.to_dag_cbor().unwrap();

        let result = handler
            .verify_block_signature(&cid, &block, &block_data)
            .await;
        assert!(
            result.is_err(),
            "corrupt signature block should be rejected"
        );
        assert!(matches!(
            MergeError::from(result.unwrap_err()),
            MergeError::SignatureVerificationFailed { .. }
        ));
    })
    .unwrap()
}

#[test]
fn verify_signature_rejects_non_utf8_identity() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();
        let mut block = make_lww_block(None);
        sign_block_ed25519(&mut block, &blockstore).await;
        let bytes = blockstore
            .get(&block.signature.unwrap())
            .await
            .unwrap()
            .unwrap();
        let mut signature = Signature::from_dag_cbor(&bytes).unwrap();
        signature.header.identity.push(0xff);
        let signature_cid = signature.generate_cid().unwrap();
        blockstore
            .put(&signature_cid, &signature.to_dag_cbor().unwrap())
            .await
            .unwrap();
        block.signature = Some(signature_cid);
        let result = handler
            .verify_block_signature(
                &block.generate_cid().unwrap(),
                &block,
                &block.to_dag_cbor().unwrap(),
            )
            .await;
        assert!(
            matches!(result.map_err(MergeError::from), Err(MergeError::SignatureVerificationFailed { reason, .. })
        if reason.contains("not valid UTF-8"))
        );
    })
    .unwrap()
}

/// Helper: sign a block with a BLS12-381 key (using blst directly), store signature in blockstore.
/// Returns (hex_pubkey, did).
async fn sign_block_bls(block: &mut Block, blockstore: &DefraBlockstore) -> (String, String) {
    // Generate a BLS secret key from random bytes
    let ikm: [u8; 32] = rand::random();
    let sk = blst::min_pk::SecretKey::key_gen(&ikm, &[]).unwrap();
    let pk = sk.sk_to_pk();

    let pk_bytes = pk.compress();
    let pub_hex = hex::encode(pk_bytes);

    let bls_pub = crypto::BlsPublicKey::from_bytes(&pk_bytes).unwrap();
    let did = crypto::keys::PublicKey::did(&bls_pub).unwrap();

    let signed_bytes = block.to_dag_cbor().unwrap();
    let dst = b"BLS_SIG_BLS12381G2_XMD:SHA-256_SSWU_RO_AUG_";
    let sig = sk.sign(&signed_bytes, dst, &pk_bytes);
    let sig_bytes = sig.compress().to_vec();

    let sig_block = Signature::new(
        SignatureHeader::new(SignatureType::BLSAugV1, pub_hex.as_bytes().to_vec()),
        sig_bytes,
    );
    let sig_data = sig_block.to_dag_cbor().unwrap();
    let sig_cid = sig_block.generate_cid().unwrap();
    blockstore.put(&sig_cid, &sig_data).await.unwrap();
    block.signature = Some(sig_cid);

    (pub_hex, did)
}

#[test]
fn verify_valid_bls_signature_returns_did() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();

        let mut block = make_lww_block(None);
        let (_pub_hex, did) = sign_block_bls(&mut block, &blockstore).await;

        let cid = block.generate_cid().unwrap();
        let block_data = block.to_dag_cbor().unwrap();

        let result = handler
            .verify_block_signature(&cid, &block, &block_data)
            .await;
        let verified_identity = result.expect("valid BLS signature should succeed");
        assert_eq!(
            verified_identity.as_deref(),
            Some(did.as_str()),
            "should return the signer's DID"
        );
        assert!(
            verified_identity.unwrap().starts_with("did:key:"),
            "verified identity should be a DID"
        );
    })
    .unwrap()
}

#[test]
fn verify_forged_bls_signature_returns_error() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();

        // Sign the original block with one BLS key
        let mut original_block = make_lww_block(None);
        sign_block_bls(&mut original_block, &blockstore).await;
        let sig_cid = original_block.signature.unwrap();

        // Create a different block but attach the original signature
        let tampered_payload = LwwDeltaPayload {
            field_name: "name".to_string(),
            collection_version_id: users_version_id().to_string(),
            priority: 1,
            data: b"FORGED".to_vec(),
        };
        let tampered_block = Block {
            delta: CrdtDelta::Lww(tampered_payload),
            heads: None,
            links: None,
            encryption: None,
            signature: Some(sig_cid),
            no_owner: false,
        };
        let cid = tampered_block.generate_cid().unwrap();
        let block_data = tampered_block.to_dag_cbor().unwrap();

        let result = handler
            .verify_block_signature(&cid, &tampered_block, &block_data)
            .await;
        assert!(result.is_err(), "forged BLS signature should be rejected");
        assert!(matches!(
            MergeError::from(result.unwrap_err()),
            MergeError::SignatureVerificationFailed { .. }
        ));
    })
    .unwrap()
}

#[test]
fn verify_attacker_identity_not_victim() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();

        // The attack scenario:
        // 1. Attacker signs a block with their own key
        // 2. Sets PushLog metadata.creator = victim's DID
        // 3. Without this fix, ACP would register doc under victim's DID
        let mut block = make_lww_block(None);
        let (_attacker_key, _pub_hex, attacker_did) =
            sign_block_ed25519(&mut block, &blockstore).await;

        let victim_did = "did:key:z6MkVICTIM_FAKE_DID";

        let cid = block.generate_cid().unwrap();
        let block_data = block.to_dag_cbor().unwrap();

        // Verification succeeds and returns ATTACKER's actual DID
        let result = handler
            .verify_block_signature(&cid, &block, &block_data)
            .await;
        let verified = result.expect("valid signature should succeed");
        assert_eq!(
            verified.as_deref(),
            Some(attacker_did.as_str()),
            "verified identity should be the actual signer, not the victim"
        );

        // effective_creator prefers verified over self-reported victim DID
        let mut metadata = BlockMetadata::normal("doc1", "col1", victim_did, None, false);
        metadata.verified_creator = verified;
        assert_eq!(
            metadata.effective_creator(),
            Some(attacker_did.as_str()),
            "effective_creator should return attacker's DID, not victim's"
        );
        assert!(
            metadata
                .effective_creator()
                .unwrap()
                .starts_with("did:key:"),
            "DID format preserved for ACP registration"
        );
    })
    .unwrap()
}

#[test]
fn batch_merge_keeps_success_and_events_when_post_commit_action_fails() {
    workers::block_on(async {
        let (handler, blockstore, bus) = make_handler_with_schema_and_bus().await;
        handler.set_composite_merge_hook(Arc::new(FailingCompositeHook));

        let mut subscription = bus.subscribe(&[EventName::Update]);
        let first = build_merge_block(&blockstore, "Alice", 30).await;
        let second = build_merge_block(&blockstore, "Bob", 31).await;
        let expected_doc_ids = [first.doc_id.clone(), second.doc_id.clone()];
        let expected_blocks = [
            (first.doc_id.clone(), first.block_data.clone()),
            (second.doc_id.clone(), second.block_data.clone()),
        ];

        let results = handler.handle_block_batch(&[first, second]).await;

        assert_eq!(results.len(), 2);
        assert!(
            results
                .iter()
                .all(|result| matches!(result, Ok(MergeOutcome::Merged))),
            "post-commit failures after commit must not turn merged blocks into failures"
        );

        let update1 = timeout(Duration::from_secs(1), subscription.recv())
            .await
            .expect("expected first update event")
            .expect("subscription closed unexpectedly");
        let update2 = timeout(Duration::from_secs(1), subscription.recv())
            .await
            .expect("expected second update event")
            .expect("subscription closed unexpectedly");

        let updates = [
            update1.as_update().expect("expected update event"),
            update2.as_update().expect("expected update event"),
        ];
        for update in updates {
            let (_, expected_block) = expected_blocks
                .iter()
                .find(|(doc_id, _)| doc_id == &update.doc_id)
                .expect("unexpected update document");
            assert_eq!(update.block.as_ref(), expected_block.as_ref());
        }

        let mut seen_doc_ids = updates.map(|update| update.doc_id.clone()).to_vec();
        seen_doc_ids.sort();

        let mut expected = expected_doc_ids.to_vec();
        expected.sort();

        assert_eq!(seen_doc_ids, expected);
        assert!(
            subscription.try_recv().is_err(),
            "batch merge should publish exactly the queued update events"
        );
    })
    .unwrap()
}

#[test]
fn synced_collection_definition_persists_short_id_mapping() {
    workers::block_on(async {
        let (handler, _blockstore) = make_handler();

        let payload = CollectionDefinitionDeltaPayload::new(1).with_name("Users");
        let block = Block {
            delta: CrdtDelta::CollectionDefinition(Box::new(payload.clone())),
            heads: None,
            links: None,
            encryption: None,
            signature: None,
            no_owner: false,
        };
        let cid = block.generate_cid().unwrap();

        let outcome = handler
            .process_collection_definition_delta(
                &cid,
                &block,
                &payload,
                &BlockMetadata::schema_sync(),
            )
            .await
            .unwrap();
        assert_eq!(outcome, MergeOutcome::Merged);

        let txn = handler.db().new_txn(true).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        let mapping = systemstore
            .get(&CollectionID::new(cid.to_string()).bytes())
            .await
            .unwrap();
        let _ = txn.discard();

        assert!(
            mapping.is_some(),
            "expected synced schema to persist a root_id mapping"
        );
    })
    .unwrap()
}

/// A counter block that arrives before its document has a value is left to
/// the composite that links it, which applies it once and marks it merged:
/// the document holds its value.
#[test]
fn counter_merge_marks_cid_merged() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_counter_schema().await;
        let mut doc = Document::new(counters_collection());
        doc.set("score", NormalValue::Int(5)).unwrap();
        doc.set_collection_version_id(counters_version_id());
        let built = db::block::builder::build_blocks_from_document(
            &storage::Crdts::default(),
            &doc,
            &counters_collection(),
            &blockstore,
        )
        .await
        .unwrap();
        let [counter_cid] = built.field_cids[..] else {
            panic!("one counter field block, got {:?}", built.field_cids);
        };
        let collection_short_id = handler
            .db()
            .get_collection("Counters")
            .unwrap()
            .unwrap()
            .resolved_root_id();
        register_test_block_owner(&handler, collection_short_id, &built.doc_id, &counter_cid).await;
        let metadata = BlockMetadata::normal(
            &built.doc_id,
            counters_collection_id(),
            "did:key:z6MkrCounterMergeTest",
            None,
            false,
        );

        let counter_block = blockstore.get(&counter_cid).await.unwrap().unwrap();
        let outcome = handler
            .handle_block(&counter_cid, &counter_block, metadata.clone())
            .await
            .unwrap();
        assert!(outcome.is_terminal_skip(), "{outcome:?}");
        assert!(!blockstore.is_merged(&counter_cid).await.unwrap());

        let outcome = handler
            .handle_block(&built.cid, &built.block, metadata)
            .await
            .unwrap();
        assert_eq!(outcome, MergeOutcome::Merged);
        assert!(blockstore.is_merged(&counter_cid).await.unwrap());
        assert_eq!(
            read_counter_value(handler.db(), &built.doc_id, "score").await,
            5
        );
    })
    .unwrap()
}

/// A counter's committed value: its part of the document value, the counter's
/// only stored copy, read through a fresh read txn on `db`.
async fn read_counter_value(db: &Arc<DB>, doc_id: &str, field: &str) -> i64 {
    let collection = db.get_collection("Counters").unwrap().unwrap();
    let txn = db.new_txn(true).await.expect("read txn");
    let doc = collection
        .get_by_doc_id(
            &txn.datastore().unwrap(),
            &txn.systemstore().unwrap(),
            &document::DocID::from_string(doc_id).unwrap(),
        )
        .await
        .unwrap()
        .expect("the document exists");
    doc.get(field)
        .and_then(NormalValue::as_int)
        .expect("the counter has a value")
}

/// Build + store a standalone counter delta block for `doc_id`/`score` with the
/// given integer increment, returning its CID and the metadata to merge it.
/// The block is persisted in the blockstore.
async fn put_counter_delta_block(
    blockstore: &Arc<DefraBlockstore>,
    _doc_id: &str,
    increment: i64,
    priority: u64,
    nonce: i64,
) -> (Cid, CounterDeltaPayload) {
    let mut delta_data = Vec::new();
    ciborium::into_writer(&increment, &mut delta_data).unwrap();
    let payload = CounterDeltaPayload {
        field_name: "score".to_string(),
        collection_version_id: counters_version_id().to_string(),
        priority,
        data: delta_data,
        nonce,
    };
    let block = Block {
        delta: CrdtDelta::Counter(payload.clone()),
        heads: None,
        links: None,
        encryption: None,
        signature: None,
        no_owner: false,
    };
    let cid = block.generate_cid().unwrap();
    let block_data = block.to_dag_cbor().unwrap();
    blockstore.put(&cid, &block_data).await.unwrap();
    (cid, payload)
}

/// An interactive increment and a concurrent replicated increment of the same
/// counter are both blind operands on the counter's part: both commit, and
/// each is applied once.
#[test]
fn interactive_counter_increment_and_concurrent_same_doc_merge_both_commit() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_counter_schema().await;
        let db = Arc::clone(handler.db());
        // Both writers use the same engine.
        let registry = DbTransactionRegistry::new(Arc::clone(&db));

        // (1) Seed the doc with score = 10.
        let handle = registry.begin(false).await.expect("begin seed");
        let created = crate::common::owned::in_txn(&registry, &handle, |ctx| {
            Box::pin(async move {
                let mutator = ctx.doc_mutator().expect("mutator");
                mutator
                    .create(
                        "Counters",
                        Document::from_json_str(r#"{"score": 10}"#, counters_collection()).unwrap(),
                    )
                    .await
                    .expect("create seed")
            })
        })
        .await;
        let doc_id = created.doc_id.to_string();
        registry.commit(&handle).await.expect("commit seed");
        assert_eq!(
            read_counter_value(&db, &doc_id, "score").await,
            10,
            "seed must store N=10"
        );

        // (2) Begin an EXPLICIT txn and increment +3 through the interactive
        // mutator. Its operand and document update belong to the open snapshot.
        let handle = registry.begin(false).await.expect("begin interactive");
        let mut update_doc =
            Document::from_json_str(r#"{"score": 13}"#, counters_collection()).unwrap();
        update_doc.set_id(document::DocID::from_string(&doc_id).unwrap());
        update_doc
            .edit(
                "score".to_string(),
                document::FieldOp::Increment(NormalValue::Int(3)),
            )
            .unwrap();
        let mut modified = rapidhash::RapidHashSet::new();
        modified.insert("score".to_string());
        crate::common::owned::in_txn(&registry, &handle, |ctx| {
            Box::pin(async move {
                let mutator = ctx.doc_mutator().expect("mutator");
                mutator
                    .update("Counters", update_doc, modified)
                    .await
                    .expect("interactive update +3");
            })
        })
        .await;
        // NOTE: NOT committed yet.

        // (3) BEFORE committing, apply a concurrent same-doc merge of +5 through the
        // REAL merge handler, in its OWN transaction: N+D2 = 15.
        let (merge_cid, merge_payload) =
            put_counter_delta_block(&blockstore, &doc_id, 5, 2, 7777).await;
        register_test_block_owner(&handler, 1, &doc_id, &merge_cid).await;
        let metadata = BlockMetadata::normal(
            &doc_id,
            counters_collection_id(),
            "did:key:z6MkrInteractiveMergeRace",
            None,
            false,
        );
        let merge_txn = db.new_txn(false).await.unwrap();
        let doc_short_id = db::docid::map::get_doc_ref(&merge_txn.systemstore().unwrap(), &doc_id)
            .await
            .unwrap()
            .unwrap()
            .doc_short_id;
        let merged = handler
            .merge_field_in_txn(
                &mut merge_txn.datastore().unwrap(),
                &merge_txn.headstore().unwrap(),
                &merge_cid,
                &CrdtDelta::Counter(merge_payload),
                metadata.collection_id,
                &doc_id,
                doc_short_id,
            )
            .await
            .expect("merge handler must apply the +5 delta");
        assert!(merged.applied());
        merge_txn.force_commit().await.unwrap();
        assert_eq!(
            read_counter_value(&db, &doc_id, "score").await,
            15,
            "merge of +5 must advance the counter to N+D2 = 15"
        );

        // (4) Now COMMIT the interactive txn. Its snapshot predates the merge, and
        // both are blind operands on one part: it commits, and nothing is lost.
        registry
            .commit(&handle)
            .await
            .expect("an increment never conflicts with a concurrent increment");
        assert_eq!(
            read_counter_value(&db, &doc_id, "score").await,
            18,
            "both increments land once: N+D2+D1 = 18"
        );
        let collection = db.get_collection("Counters").unwrap().unwrap();
        let reader = db.new_txn(true).await.unwrap();
        let doc = collection
            .get_by_doc_id(
                &reader.datastore().unwrap(),
                &reader.systemstore().unwrap(),
                &document::DocID::from_string(&doc_id).unwrap(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            doc.get("score"),
            Some(&NormalValue::Int(18)),
            "the document value includes the replicated and the local increment"
        );
    })
    .unwrap()
}

/// A standalone counter block for a document with no value yet is left to its
/// composite, on every delivery: it writes no value and claims no applied key,
/// so the composite still applies it once.
#[test]
fn counter_merge_of_an_unmaterialized_document_waits_for_its_composite() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_counter_schema().await;
        let doc_id = DocID::new_v0(
            "bafyreihgg6a5auqhikq4nvw6fj3kbreovdbazlisbs5kerkahoqwwiz75i"
                .parse()
                .unwrap(),
        )
        .to_string();
        let (cid, payload) = put_counter_delta_block(&blockstore, &doc_id, 5, 1, 4242).await;
        register_test_block_owner(&handler, 1, &doc_id, &cid).await;

        let txn = handler.db().new_txn(false).await.unwrap();
        let doc_short_id = db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &doc_id)
            .await
            .unwrap()
            .unwrap()
            .doc_short_id;
        {
            let mut datastore = txn.datastore().unwrap();
            let headstore = txn.headstore().unwrap();
            for _ in 0..2 {
                let result = handler
                    .merge_field_in_txn(
                        &mut datastore,
                        &headstore,
                        &cid,
                        &CrdtDelta::Counter(payload.clone()),
                        Some(counters_collection_id()),
                        &doc_id,
                        doc_short_id,
                    )
                    .await
                    .unwrap();
                assert!(!result.applied());
                assert_eq!(result.value(), None);
            }
            let applied_key =
                storage::keys::HeadstorePriorityKey::new(doc_short_id, payload.priority, cid)
                    .bytes();
            assert!(!headstore.has(&applied_key).await.unwrap());
        }
        txn.force_commit().await.unwrap();

        let collection = handler.db().get_collection("Counters").unwrap().unwrap();
        let reader = handler.db().new_txn(true).await.unwrap();
        let stored = collection
            .get_by_doc_id(
                &reader.datastore().unwrap(),
                &reader.systemstore().unwrap(),
                &DocID::from_string(&doc_id).unwrap(),
            )
            .await
            .unwrap();
        assert!(stored.is_none(), "no partial document value was written");
    })
    .unwrap()
}

/// A counter block two stored documents share lands once on each of them,
/// also after the first one marked it merged: each counter ends at its own
/// value plus 5.
#[test]
fn a_shared_counter_block_lands_once_on_each_stored_document() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_counter_schema().await;
        let db = Arc::clone(handler.db());
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let mut docs = Vec::new();
        for seed in [0_i64, 10] {
            let handle = registry.begin(false).await.expect("begin seed");
            let created = crate::common::owned::in_txn(&registry, &handle, move |ctx| {
                Box::pin(async move {
                    let mutator = ctx.doc_mutator().expect("mutator");
                    mutator
                        .create(
                            "Counters",
                            Document::from_json_str(
                                &format!(r#"{{"score": {seed}}}"#),
                                counters_collection(),
                            )
                            .unwrap(),
                        )
                        .await
                        .expect("create seed")
                })
            })
            .await;
            docs.push((created.doc_id.to_string(), seed));
            registry.commit(&handle).await.expect("commit seed");
        }
        let (cid, payload) = put_counter_delta_block(&blockstore, &docs[0].0, 5, 1, 7).await;

        for (index, (doc_id, _)) in docs.iter().enumerate() {
            let txn = db.new_txn(false).await.unwrap();
            let doc_short_id = {
                let systemstore = txn.systemstore().unwrap();
                db::docid::map::get_doc_ref(&systemstore, doc_id)
                    .await
                    .unwrap()
                    .unwrap()
                    .doc_short_id
            };
            {
                let mut datastore = txn.datastore().unwrap();
                let headstore = txn.headstore().unwrap();
                for attempt in 0..2 {
                    let result = handler
                        .merge_field_in_txn(
                            &mut datastore,
                            &headstore,
                            &cid,
                            &CrdtDelta::Counter(payload.clone()),
                            Some(counters_collection_id()),
                            doc_id,
                            doc_short_id,
                        )
                        .await
                        .unwrap();
                    assert_eq!(result.applied(), attempt == 0, "{doc_id}");
                }
            }
            txn.force_commit().await.unwrap();
            if index == 0 {
                blockstore.mark_as_merged(&cid).await.unwrap();
            }
        }

        for (doc_id, seed) in &docs {
            assert_eq!(read_counter_value(&db, doc_id, "score").await, seed + 5);
        }
    })
    .unwrap()
}

/// A counter block on a field its collection declares LWW is refused, as Go
/// refuses a delta of another CRDT type: the refusal is terminal, nothing is
/// written, and the document still reads with its value.
#[test]
fn a_counter_block_on_an_lww_field_is_refused() {
    workers::block_on(async {
        let (handler, blockstore, _bus) = make_handler_with_schema_and_bus().await;
        let collection = handler.db().get_collection("Users").unwrap().unwrap();
        let mut doc =
            Document::from_json_str(r#"{"name": "Ann", "age": 30}"#, users_collection()).unwrap();
        let (doc_id, doc_short_id, _) = create_doc_locally(&handler, &collection, &mut doc).await;
        let doc_id = doc_id.to_string();

        let mut data = Vec::new();
        ciborium::into_writer(&5_i64, &mut data).unwrap();
        let payload = CounterDeltaPayload {
            field_name: "age".to_string(),
            collection_version_id: users_version_id().to_string(),
            priority: 2,
            data,
            nonce: 1,
        };
        let block = Block::new(CrdtDelta::Counter(payload.clone()), vec![], vec![]);
        let cid = block.generate_cid().unwrap();
        let block_data = block.to_dag_cbor().unwrap();
        blockstore.put(&cid, &block_data).await.unwrap();
        register_test_block_owner(&handler, collection.resolved_root_id(), &doc_id, &cid).await;

        let txn = handler.db().new_txn(false).await.unwrap();
        let error = handler
            .merge_field_in_txn(
                &mut txn.datastore().unwrap(),
                &txn.headstore().unwrap(),
                &cid,
                &CrdtDelta::Counter(payload),
                Some(users_collection_id()),
                &doc_id,
                doc_short_id,
            )
            .await
            .err()
            .expect("a counter block on an LWW field is refused");
        let error = MergeError::from(error);
        txn.force_discard().unwrap();
        let message = error.to_string();
        assert!(
            matches!(error, MergeError::UnsupportedDelta(_))
                && message.contains("'age'")
                && message.contains("LwwRegister")
                && message.contains("counter"),
            "{message}"
        );
        assert_eq!(
            handler.error_disposition(&error),
            MergeErrorDisposition::Terminal
        );

        let metadata = BlockMetadata::normal(
            &doc_id,
            users_collection_id(),
            "did:key:z6MkrMismatchedBlock",
            None,
            false,
        );
        let outcome = handler
            .handle_block(&cid, &block_data, metadata)
            .await
            .unwrap();
        assert!(outcome.is_rejected(), "{outcome:?}");

        let reader = handler.db().new_txn(true).await.unwrap();
        let stored = collection
            .get_by_doc_id(
                &reader.datastore().unwrap(),
                &reader.systemstore().unwrap(),
                &DocID::from_string(&doc_id).unwrap(),
            )
            .await
            .unwrap()
            .expect("the document still reads");
        assert_eq!(stored.get("age"), Some(&NormalValue::Int(30)));
    })
    .unwrap()
}

/// A Text block on a field its collection declares LWW is refused the same
/// way: a terminal refusal naming the field and both types.
#[test]
fn a_text_block_on_an_lww_field_is_refused() {
    workers::block_on(async {
        let (handler, blockstore, _bus) = make_handler_with_schema_and_bus().await;
        let collection = handler.db().get_collection("Users").unwrap().unwrap();
        let mut doc =
            Document::from_json_str(r#"{"name": "Ann", "age": 30}"#, users_collection()).unwrap();
        let (doc_id, doc_short_id, _) = create_doc_locally(&handler, &collection, &mut doc).await;
        let doc_id = doc_id.to_string();

        let payload = TextDeltaPayload {
            field_name: "name".to_string(),
            collection_version_id: users_version_id().to_string(),
            priority: 2,
            data: defra_core::TextEdits {
                ops: defra_core::TextOp::diff("", "Bo"),
                len: 2,
            }
            .encode()
            .unwrap(),
        };
        let block = Block::new(CrdtDelta::Text(payload.clone()), vec![], vec![]);
        let cid = block.generate_cid().unwrap();
        blockstore
            .put(&cid, &block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        register_test_block_owner(&handler, collection.resolved_root_id(), &doc_id, &cid).await;

        let txn = handler.db().new_txn(false).await.unwrap();
        let error = handler
            .merge_field_in_txn(
                &mut txn.datastore().unwrap(),
                &txn.headstore().unwrap(),
                &cid,
                &CrdtDelta::Text(payload),
                Some(users_collection_id()),
                &doc_id,
                doc_short_id,
            )
            .await
            .err()
            .expect("a Text block on an LWW field is refused");
        let error = MergeError::from(error);
        txn.force_discard().unwrap();
        let message = error.to_string();
        assert!(
            matches!(error, MergeError::UnsupportedDelta(_))
                && message.contains("'name'")
                && message.contains("LwwRegister")
                && message.contains("text"),
            "{message}"
        );
        assert_eq!(
            handler.error_disposition(&error),
            MergeErrorDisposition::Terminal
        );
    })
    .unwrap()
}

#[test]
fn composite_merge_skips_locally_merged_counter_parent() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_counter_schema().await;
        let collection = handler
            .db()
            .find_collection_by_id(counters_collection_id())
            .unwrap()
            .expect("counter collection should exist");

        let mut doc = Document::new(collection.schema_arc());
        doc.set("score", NormalValue::Int(10)).unwrap();
        doc.set_collection_version_id(counters_version_id());
        let (doc_id, _doc_short_id, local_blocks) =
            create_doc_locally(&handler, &collection, &mut doc).await;
        let doc_id_str = doc_id.to_string();
        assert!(
            blockstore.is_merged(&local_blocks.cid).await.unwrap(),
            "locally-created composite blocks are already merged"
        );

        let mut update_data = Vec::new();
        ciborium::into_writer(&10_i64, &mut update_data).unwrap();
        let update_field_payload = CounterDeltaPayload {
            field_name: "score".to_string(),
            collection_version_id: counters_version_id().to_string(),
            priority: 2,
            data: update_data,
            nonce: 99,
        };
        let update_field_block = Block::new(
            CrdtDelta::Counter(update_field_payload),
            local_blocks.field_cids.clone(),
            vec![],
        );
        let update_field_cid = update_field_block.generate_cid().unwrap();
        let update_field_data = update_field_block.to_dag_cbor().unwrap();
        blockstore
            .put(&update_field_cid, &update_field_data)
            .await
            .unwrap();

        let update_payload = CompositeDeltaPayload {
            collection_version_id: counters_version_id().to_string(),
            priority: 2,
            status: 1,
        };
        let update_composite_block = Block::new(
            CrdtDelta::Composite(update_payload.clone()),
            vec![local_blocks.cid],
            vec![DAGLink::new("score", update_field_cid)],
        );
        let update_composite_cid = update_composite_block.generate_cid().unwrap();
        let update_composite_data = update_composite_block.to_dag_cbor().unwrap();
        blockstore
            .put(&update_composite_cid, &update_composite_data)
            .await
            .unwrap();

        let metadata = BlockMetadata::normal(
            &doc_id_str,
            counters_collection_id(),
            "did:key:z6MkrCompositeCounterParent",
            None,
            false,
        );
        let outcome = handler
            .process_composite_delta(
                &update_composite_cid,
                &update_composite_block,
                &update_payload,
                &metadata,
                false,
                0,
            )
            .await
            .unwrap();
        assert_eq!(outcome, MergeOutcome::Merged);

        let stored = {
            let txn = handler.db().new_txn(true).await.unwrap();
            let stored = {
                let datastore = txn.datastore().unwrap();
                let systemstore = txn.systemstore().unwrap();
                collection
                    .get_by_doc_id(&datastore, &systemstore, &doc_id)
                    .await
                    .unwrap()
                    .expect("document should still exist")
            };
            txn.force_discard().unwrap();
            stored
        };
        assert_eq!(stored.get("score"), Some(&NormalValue::Int(20)));
    })
    .unwrap()
}

async fn make_handler_with_immutable_schema() -> (DbMergeHandler, Arc<DefraBlockstore>) {
    let (handler, blockstore, _) = make_handler_with_immutable_schema_and_bus().await;
    (handler, blockstore)
}

async fn make_handler_with_immutable_schema_and_bus(
) -> (DbMergeHandler, Arc<DefraBlockstore>, Arc<ChannelBus>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let bus = Arc::new(ChannelBus::new());
    let mut db = DB::from_arc(store.clone()).unwrap();
    db.set_event_bus(bus.clone());
    let db = Arc::new(db);

    db.add_collection(&defra_core::RequestContext::ambient(), AGENTDOCS_SDL)
        .await
        .unwrap();

    let blockstore = Arc::new(DefraBlockstore::new(store, false));
    let handler = DbMergeHandler::new(db, blockstore.clone());
    (handler, blockstore, bus)
}

/// Remote-merge enforcement of `@immutable` (filtered-replication B3 hazard).
///
/// A higher-priority remote composite delta that flips an immutable field
/// must be rejected by the merge handler, leaving the local value intact.
/// This guards the `composite_persist.rs` path, which re-implements the
/// check independently of the local-write validator — so it needs its own
/// coverage. Honest two-node e2e cannot reach this: local validation blocks
/// the originating update and content-addressed doc IDs prevent honest
/// divergence, so the conflicting delta is crafted directly here.
#[test]
fn remote_composite_merge_rejects_immutable_field_change() {
    workers::block_on(async {
        let (handler, blockstore, bus) = make_handler_with_immutable_schema_and_bus().await;
        let collection = handler
            .db()
            .find_collection_by_id(agentdocs_collection_id())
            .unwrap()
            .expect("agentdocs collection should exist");

        let mut doc = Document::new(collection.schema_arc());
        doc.set(
            "agent_did",
            NormalValue::String("did:key:alice".to_string()),
        )
        .unwrap();
        doc.set("body", NormalValue::String("v1".to_string()))
            .unwrap();
        doc.set_collection_version_id(agentdocs_version_id());

        // Persist the initial document locally (agent_did = alice).
        let (doc_id, _doc_short_id, create_blocks) =
            create_doc_locally(&handler, &collection, &mut doc).await;
        let doc_id_str = doc_id.to_string();
        let mut merge_events = bus.subscribe(&[EventName::MergeComplete]);

        // Craft a higher-priority remote update that flips the immutable field.
        let mut update_data = Vec::new();
        ciborium::into_writer(
            &NormalValue::String("did:key:bob".to_string()),
            &mut update_data,
        )
        .unwrap();
        let update_field_payload = LwwDeltaPayload {
            field_name: "agent_did".to_string(),
            collection_version_id: agentdocs_version_id().to_string(),
            priority: 2,
            data: update_data,
        };
        let update_field_block = Block::new(
            CrdtDelta::Lww(update_field_payload),
            create_blocks.field_cids.clone(),
            vec![],
        );
        let update_field_cid = update_field_block.generate_cid().unwrap();
        blockstore
            .put(
                &update_field_cid,
                &update_field_block.to_dag_cbor().unwrap(),
            )
            .await
            .unwrap();

        let update_payload = CompositeDeltaPayload {
            collection_version_id: agentdocs_version_id().to_string(),
            priority: 2,
            status: 1,
        };
        let update_composite_block = Block::new(
            CrdtDelta::Composite(update_payload.clone()),
            vec![create_blocks.cid],
            vec![DAGLink::new("agent_did", update_field_cid)],
        );
        let update_composite_cid = update_composite_block.generate_cid().unwrap();
        blockstore
            .put(
                &update_composite_cid,
                &update_composite_block.to_dag_cbor().unwrap(),
            )
            .await
            .unwrap();

        let metadata = BlockMetadata::normal(
            &doc_id_str,
            agentdocs_collection_id(),
            "did:key:z6MkrRemoteImmutableMerge",
            None,
            false,
        );
        let outcome = handler
            .process_composite_delta(
                &update_composite_cid,
                &update_composite_block,
                &update_payload,
                &metadata,
                false,
                0,
            )
            .await
            .expect("an immutable-field rejection is a terminal skip, not a hard error");

        // The rejection must be TERMINAL (skipped), not a transient Err — a hard
        // error would leave the CID unmarked and re-fetched on every sync pass.
        assert!(
            outcome.is_terminal_skip(),
            "remote merge changing an immutable field must be terminally skipped, got {outcome:?}"
        );
        let reported_remote = std::iter::from_fn(|| merge_events.try_recv().ok()).any(|event| {
            event
                .as_merge_complete()
                .is_some_and(|merge| merge.cid == update_composite_cid)
        });
        assert!(
            !reported_remote,
            "a refused composite must not be reported as merged"
        );

        // The locally-stored immutable value must be unchanged.
        let stored = {
            let txn = handler.db().new_txn(true).await.unwrap();
            let stored = {
                let datastore = txn.datastore().unwrap();
                let systemstore = txn.systemstore().unwrap();
                collection
                    .get_by_doc_id(&datastore, &systemstore, &doc_id)
                    .await
                    .unwrap()
                    .expect("document should still exist")
            };
            txn.force_discard().unwrap();
            stored
        };
        assert_eq!(
            stored.get("agent_did"),
            Some(&NormalValue::String("did:key:alice".to_string())),
            "immutable field must survive a rejected remote merge"
        );
    })
    .unwrap()
}

/// Clearing an @immutable field (an empty/tombstone LWW delta) is also a
/// change and must be rejected — not silently applied to the field store.
#[test]
fn remote_composite_merge_rejects_immutable_field_clear() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_immutable_schema().await;
        let collection = handler
            .db()
            .find_collection_by_id(agentdocs_collection_id())
            .unwrap()
            .expect("agentdocs collection should exist");

        let mut doc = Document::new(collection.schema_arc());
        doc.set(
            "agent_did",
            NormalValue::String("did:key:alice".to_string()),
        )
        .unwrap();
        doc.set("body", NormalValue::String("v1".to_string()))
            .unwrap();
        doc.set_collection_version_id(agentdocs_version_id());

        let (doc_id, _doc_short_id, create_blocks) =
            create_doc_locally(&handler, &collection, &mut doc).await;
        let doc_id_str = doc_id.to_string();

        // Tombstone: an LWW delta with empty data clears the field.
        let clear_field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "agent_did".to_string(),
                collection_version_id: agentdocs_version_id().to_string(),
                priority: 2,
                data: Vec::new(),
            }),
            create_blocks.field_cids.clone(),
            vec![],
        );
        let clear_field_cid = clear_field.generate_cid().unwrap();
        blockstore
            .put(&clear_field_cid, &clear_field.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let clear_payload = CompositeDeltaPayload {
            collection_version_id: agentdocs_version_id().to_string(),
            priority: 2,
            status: 1,
        };
        let clear_composite = Block::new(
            CrdtDelta::Composite(clear_payload.clone()),
            vec![create_blocks.cid],
            vec![DAGLink::new("agent_did", clear_field_cid)],
        );
        let clear_cid = clear_composite.generate_cid().unwrap();
        blockstore
            .put(&clear_cid, &clear_composite.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let outcome = handler
            .process_composite_delta(
                &clear_cid,
                &clear_composite,
                &clear_payload,
                &BlockMetadata::normal(
                    &doc_id_str,
                    agentdocs_collection_id(),
                    "did:key:z6MkrClr",
                    None,
                    false,
                ),
                false,
                0,
            )
            .await
            .expect("immutable clear rejection is a terminal skip, not a hard error");
        assert!(
            outcome.is_terminal_skip(),
            "clearing an immutable field must be terminally skipped, got {outcome:?}"
        );
    })
    .unwrap()
}

/// A remotely-deleted document still retains its bytes (handle_deletion only
/// sets the marker), so a later merge that re-materializes it must NOT be able
/// to change an immutable field via delete+recreate. Without the
/// deleted-inclusive baseline read, get_with_datastore returns None and the
/// check is skipped.
#[test]
fn remote_merge_rejects_immutable_change_after_delete() {
    workers::block_on(async {
    let (handler, blockstore) = make_handler_with_immutable_schema().await;
    let collection = handler
        .db()
        .find_collection_by_id(agentdocs_collection_id())
        .unwrap()
        .expect("agentdocs collection should exist");

    let mut doc = Document::new(collection.schema_arc());
    doc.set(
        "agent_did",
        NormalValue::String("did:key:alice".to_string()),
    ).unwrap();
    doc.set("body", NormalValue::String("v1".to_string())).unwrap();
    doc.set_collection_version_id(agentdocs_version_id());

    let (doc_id, _doc_short_id, create_blocks) =
        create_doc_locally(&handler, &collection, &mut doc).await;
    let doc_id_str = doc_id.to_string();

    // Remote deletion (status = 2): sets the deleted marker, retains bytes.
    let delete_payload = CompositeDeltaPayload {
        collection_version_id: agentdocs_version_id().to_string(),
        priority: 2,
        status: 2,
    };
    let delete_block = Block::new(
        CrdtDelta::Composite(delete_payload.clone()),
        vec![create_blocks.cid],
        vec![],
    );
    let delete_cid = delete_block.generate_cid().unwrap();
    blockstore
        .put(&delete_cid, &delete_block.to_dag_cbor().unwrap())
        .await
        .unwrap();
    let delete_meta = BlockMetadata::normal(
        &doc_id_str,
        agentdocs_collection_id(),
        "did:key:z6MkrDeleter",
        None,
        false,
    );
    let delete_outcome = handler
        .process_composite_delta(
            &delete_cid,
            &delete_block,
            &delete_payload,
            &delete_meta,
            false,
            0,
        )
        .await
        .expect("delete merge");
    assert_eq!(delete_outcome, MergeOutcome::Merged);

    // Remote re-materialize with a CHANGED immutable field (priority 3).
    let mut update_data = Vec::new();
    ciborium::into_writer(
        &NormalValue::String("did:key:bob".to_string()),
        &mut update_data,
    )
    .unwrap();
    let recreate_field_payload = LwwDeltaPayload {
        field_name: "agent_did".to_string(),
        collection_version_id: agentdocs_version_id().to_string(),
        priority: 3,
        data: update_data,
    };
    let recreate_field_block = Block::new(
        CrdtDelta::Lww(recreate_field_payload),
        create_blocks.field_cids.clone(),
        vec![],
    );
    let recreate_field_cid = recreate_field_block.generate_cid().unwrap();
    blockstore
        .put(
            &recreate_field_cid,
            &recreate_field_block.to_dag_cbor().unwrap(),
        )
        .await
        .unwrap();

    let recreate_payload = CompositeDeltaPayload {
        collection_version_id: agentdocs_version_id().to_string(),
        priority: 3,
        status: 1,
    };
    let recreate_block = Block::new(
        CrdtDelta::Composite(recreate_payload.clone()),
        vec![delete_cid],
        vec![DAGLink::new("agent_did", recreate_field_cid)],
    );
    let recreate_cid = recreate_block.generate_cid().unwrap();
    blockstore
        .put(&recreate_cid, &recreate_block.to_dag_cbor().unwrap())
        .await
        .unwrap();
    let recreate_meta = BlockMetadata::normal(
        &doc_id_str,
        agentdocs_collection_id(),
        "did:key:z6MkrRecreator",
        None,
        false,
    );
    let outcome = handler
        .process_composite_delta(
            &recreate_cid,
            &recreate_block,
            &recreate_payload,
            &recreate_meta,
            false,
            0,
        )
        .await
        .expect("an immutable rejection is a terminal skip, not a hard error");
    assert!(
            outcome.is_terminal_skip(),
            "re-materializing a deleted doc with a changed immutable field must be rejected, got {outcome:?}"
        );
})
    .unwrap()
}

/// A composite that does NOT touch an immutable field must not be rejected,
/// even against a deleted prior version. Only linked immutable fields are
/// validated, so a partial update is not falsely flagged.
#[test]
fn remote_merge_allows_partial_update_to_deleted_doc() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_immutable_schema().await;
        let collection = handler
            .db()
            .find_collection_by_id(agentdocs_collection_id())
            .unwrap()
            .expect("agentdocs collection should exist");

        let mut doc = Document::new(collection.schema_arc());
        doc.set(
            "agent_did",
            NormalValue::String("did:key:alice".to_string()),
        )
        .unwrap();
        doc.set("body", NormalValue::String("v1".to_string()))
            .unwrap();
        doc.set_collection_version_id(agentdocs_version_id());

        let (doc_id, _doc_short_id, create_blocks) =
            create_doc_locally(&handler, &collection, &mut doc).await;
        let doc_id_str = doc_id.to_string();

        // Delete (status 2).
        let delete_payload = CompositeDeltaPayload {
            collection_version_id: agentdocs_version_id().to_string(),
            priority: 2,
            status: 2,
        };
        let delete_block = Block::new(
            CrdtDelta::Composite(delete_payload.clone()),
            vec![create_blocks.cid],
            vec![],
        );
        let delete_cid = delete_block.generate_cid().unwrap();
        blockstore
            .put(&delete_cid, &delete_block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        handler
            .process_composite_delta(
                &delete_cid,
                &delete_block,
                &delete_payload,
                &BlockMetadata::normal(
                    &doc_id_str,
                    agentdocs_collection_id(),
                    "did:key:z6MkrDel",
                    None,
                    false,
                ),
                false,
                0,
            )
            .await
            .expect("delete merge");

        // Re-materialize touching only the (mutable) body field — must be allowed.
        let mut body_data = Vec::new();
        ciborium::into_writer(&NormalValue::String("v2".to_string()), &mut body_data).unwrap();
        let body_payload = LwwDeltaPayload {
            field_name: "body".to_string(),
            collection_version_id: agentdocs_version_id().to_string(),
            priority: 3,
            data: body_data,
        };
        let body_block = Block::new(
            CrdtDelta::Lww(body_payload),
            create_blocks.field_cids.clone(),
            vec![],
        );
        let body_cid = body_block.generate_cid().unwrap();
        blockstore
            .put(&body_cid, &body_block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let recreate_payload = CompositeDeltaPayload {
            collection_version_id: agentdocs_version_id().to_string(),
            priority: 3,
            status: 1,
        };
        let recreate_block = Block::new(
            CrdtDelta::Composite(recreate_payload.clone()),
            vec![delete_cid],
            vec![DAGLink::new("body", body_cid)],
        );
        let recreate_cid = recreate_block.generate_cid().unwrap();
        blockstore
            .put(&recreate_cid, &recreate_block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let outcome = handler
            .process_composite_delta(
                &recreate_cid,
                &recreate_block,
                &recreate_payload,
                &BlockMetadata::normal(
                    &doc_id_str,
                    agentdocs_collection_id(),
                    "did:key:z6MkrRe",
                    None,
                    false,
                ),
                false,
                0,
            )
            .await
            .expect("partial update merge");
        assert!(
        !outcome.is_terminal_skip(),
        "a partial update that does not touch an immutable field must be allowed, got {outcome:?}"
    );
    })
    .unwrap()
}

/// Batch path: a composite that changes an @immutable field is terminally
/// skipped and leaves NO partial write (not even of its sibling mutable
/// field), while a valid block in the same batch still commits.
#[test]
fn batch_merge_rejects_immutable_change_without_partial_write() {
    workers::block_on(async {
        let (handler, blockstore, bus) = make_handler_with_immutable_schema_and_bus().await;
        let collection = handler
            .db()
            .find_collection_by_id(agentdocs_collection_id())
            .unwrap()
            .expect("agentdocs collection should exist");

        let mut doc = Document::new(collection.schema_arc());
        doc.set(
            "agent_did",
            NormalValue::String("did:key:alice".to_string()),
        )
        .unwrap();
        doc.set("body", NormalValue::String("v1".to_string()))
            .unwrap();
        doc.set_collection_version_id(agentdocs_version_id());

        let (doc_id, _doc_short_id, create_blocks) =
            create_doc_locally(&handler, &collection, &mut doc).await;
        let doc_id_str = doc_id.to_string();

        // Violating composite: changes the immutable agent_did AND a benign body.
        let encode = |s: &str| {
            let mut b = Vec::new();
            ciborium::into_writer(&NormalValue::String(s.to_string()), &mut b).unwrap();
            b
        };
        let did_block = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "agent_did".to_string(),
                collection_version_id: agentdocs_version_id().to_string(),
                priority: 2,
                data: encode("did:key:bob"),
            }),
            create_blocks.field_cids.clone(),
            vec![],
        );
        let did_cid = did_block.generate_cid().unwrap();
        blockstore
            .put(&did_cid, &did_block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let body_block = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "body".to_string(),
                collection_version_id: agentdocs_version_id().to_string(),
                priority: 2,
                data: encode("hijacked"),
            }),
            create_blocks.field_cids.clone(),
            vec![],
        );
        let body_cid = body_block.generate_cid().unwrap();
        blockstore
            .put(&body_cid, &body_block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let bad_payload = CompositeDeltaPayload {
            collection_version_id: agentdocs_version_id().to_string(),
            priority: 2,
            status: 1,
        };
        let bad_block = Block::new(
            CrdtDelta::Composite(bad_payload),
            vec![create_blocks.cid],
            vec![
                DAGLink::new("agent_did", did_cid),
                DAGLink::new("body", body_cid),
            ],
        );
        let bad_cid = bad_block.generate_cid().unwrap();
        blockstore
            .put(&bad_cid, &bad_block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let mut merge_events = bus.subscribe(&[EventName::MergeComplete]);
        let bad_merge = MergeBlock {
            cid: bad_cid,
            block_data: bytes::Bytes::from(bad_block.to_dag_cbor().unwrap()),
            doc_id: doc_id_str.clone(),
            collection_id: agentdocs_collection_id().to_string(),
            creator: "did:key:z6MkrBad".to_string(),
            sender_peer: Some("peer1".to_string()),
            is_explicit_replicator: false,
            explicit_replay_authorization: None,
            verified_creator: None,
        };

        // Valid sibling: a fresh document in the same batch.
        let mut sibling = Document::new(collection.schema_arc());
        sibling
            .set(
                "agent_did",
                NormalValue::String("did:key:carol".to_string()),
            )
            .unwrap();
        sibling
            .set("body", NormalValue::String("sibling".to_string()))
            .unwrap();
        let sibling_result = db::block::builder::build_blocks_from_document(
            &storage::Crdts::default(),
            &sibling,
            &agentdocs_collection(),
            &blockstore,
        )
        .await
        .unwrap();
        let sibling_id = sibling_result.doc_id.clone();
        let sibling_merge = MergeBlock {
            cid: sibling_result.cid,
            block_data: sibling_result.block,
            doc_id: sibling_result.doc_id,
            collection_id: agentdocs_collection_id().to_string(),
            creator: "did:key:z6MkrSib".to_string(),
            sender_peer: Some("peer1".to_string()),
            is_explicit_replicator: false,
            explicit_replay_authorization: None,
            verified_creator: None,
        };

        let results = handler
            .handle_block_batch(&[bad_merge, sibling_merge])
            .await;
        assert!(
            matches!(results[0], Ok(ref o) if o.is_terminal_skip()),
            "immutable-violating batch block must be terminally skipped, got {:?}",
            results[0]
        );
        let reported_refused = std::iter::from_fn(|| merge_events.try_recv().ok()).any(|event| {
            event
                .as_merge_complete()
                .is_some_and(|merge| merge.cid == bad_cid)
        });
        assert!(
            !reported_refused,
            "a refused composite must not be reported as merged"
        );
        assert!(
            matches!(results[1], Ok(MergeOutcome::Merged)),
            "valid sibling block must commit, got {:?}",
            results[1]
        );

        // No partial write: neither the immutable field NOR the benign body of the
        // rejected composite persisted; the sibling did.
        let txn = handler.db().new_txn(true).await.unwrap();
        let (doc1, sibling_present) = {
            let datastore = txn.datastore().unwrap();
            let systemstore = txn.systemstore().unwrap();
            let doc1 = collection
                .get_by_doc_id(&datastore, &systemstore, &doc_id)
                .await
                .unwrap()
                .expect("doc1 exists");
            let sibling_present = collection
                .get_by_doc_id(
                    &datastore,
                    &systemstore,
                    &DocID::from_string(&sibling_id).unwrap(),
                )
                .await
                .unwrap()
                .is_some();
            (doc1, sibling_present)
        };
        txn.force_discard().unwrap();

        assert_eq!(
            doc1.get("agent_did"),
            Some(&NormalValue::String("did:key:alice".to_string())),
            "immutable field must be unchanged"
        );
        assert_eq!(
            doc1.get("body"),
            Some(&NormalValue::String("v1".to_string())),
            "rejected composite must not have written its sibling field (no partial write)"
        );
        assert!(sibling_present, "valid sibling document must be committed");
    })
    .unwrap()
}

#[test]
fn composite_lww_reseeds_from_local_doc_when_crdt_store_is_stale() {
    workers::block_on(async {
        let (handler, blockstore, _bus) = make_handler_with_schema_and_bus().await;
        let collection = handler
            .db()
            .find_collection_by_id(users_collection_id())
            .unwrap()
            .expect("users collection should exist");

        let mut doc = Document::new(collection.schema_arc());
        doc.set("age", NormalValue::Int(21)).unwrap();
        doc.set_collection_version_id(users_version_id());

        let (doc_id, _doc_short_id, create_blocks) =
            create_doc_locally(&handler, &collection, &mut doc).await;
        let doc_id_str = doc_id.to_string();

        doc.set("age", NormalValue::Int(60)).unwrap();
        let mut modified_fields = RapidHashSet::new();
        modified_fields.insert("age".to_string());
        {
            let txn = handler.db().new_txn(false).await.unwrap();
            {
                let datastore = txn.datastore().unwrap();
                let headstore = txn.headstore().unwrap();
                let raw_blockstore = txn.blockstore().unwrap();
                collection
                    .save_with_datastore(&datastore, &doc, _doc_short_id)
                    .await
                    .unwrap();
                db::block::builder::write_document_blocks(
                    &raw_blockstore,
                    &headstore,
                    &doc,
                    &users_collection(),
                    db::block::builder::DocRef::new(collection.resolved_root_id(), _doc_short_id),
                    Some(&modified_fields),
                    None,
                    None,
                    None,
                )
                .await
                .unwrap();
            }
            txn.force_commit().await.unwrap();
        }

        let mut stale_value = Vec::new();
        ciborium::into_writer(&NormalValue::Int(30), &mut stale_value).unwrap();
        {
            // A stale register: value 30 at priority 2 (varint `2`).
            let register = storage::keys::CRDTValueKey::new(
                users_version_id().to_string(),
                doc_id_str.as_bytes().to_vec(),
                "age".to_string(),
            );
            let txn = handler.db().new_txn(false).await.unwrap();
            {
                let datastore = txn.datastore().unwrap();
                datastore
                    .set(&register.bytes(), &stale_value)
                    .await
                    .unwrap();
                datastore
                    .set(&register.priority_key().bytes(), &[2])
                    .await
                    .unwrap();
            }
            txn.force_commit().await.unwrap();
        }

        let incoming_field_payload = LwwDeltaPayload {
            field_name: "age".to_string(),
            collection_version_id: users_version_id().to_string(),
            priority: 2,
            data: stale_value,
        };
        let incoming_field_block = Block::new(
            CrdtDelta::Lww(incoming_field_payload),
            create_blocks.field_cids.clone(),
            vec![],
        );
        let incoming_field_cid = incoming_field_block.generate_cid().unwrap();
        let incoming_field_data = incoming_field_block.to_dag_cbor().unwrap();
        blockstore
            .put(&incoming_field_cid, &incoming_field_data)
            .await
            .unwrap();

        let incoming_composite_payload = CompositeDeltaPayload {
            collection_version_id: users_version_id().to_string(),
            priority: 2,
            status: 1,
        };
        let incoming_composite_block = Block::new(
            CrdtDelta::Composite(incoming_composite_payload.clone()),
            vec![create_blocks.cid],
            vec![DAGLink::new("age", incoming_field_cid)],
        );
        let incoming_composite_cid = incoming_composite_block.generate_cid().unwrap();
        let incoming_composite_data = incoming_composite_block.to_dag_cbor().unwrap();
        blockstore
            .put(&incoming_composite_cid, &incoming_composite_data)
            .await
            .unwrap();

        let metadata = BlockMetadata::normal(
            &doc_id_str,
            users_collection_id(),
            "did:key:z6MkrCompositeStaleLww",
            None,
            false,
        );
        let outcome = handler
            .process_composite_delta(
                &incoming_composite_cid,
                &incoming_composite_block,
                &incoming_composite_payload,
                &metadata,
                false,
                0,
            )
            .await
            .unwrap();
        assert_eq!(outcome, MergeOutcome::Merged);

        let stored = {
            let txn = handler.db().new_txn(true).await.unwrap();
            let stored = {
                let datastore = txn.datastore().unwrap();
                let systemstore = txn.systemstore().unwrap();
                collection
                    .get_by_doc_id(&datastore, &systemstore, &doc_id)
                    .await
                    .unwrap()
                    .expect("document should exist")
            };
            txn.force_discard().unwrap();
            stored
        };
        assert_eq!(stored.get("age"), Some(&NormalValue::Int(60)));
    })
    .unwrap()
}

#[test]
fn composite_parent_replay_updates_headstore_for_merged_parent() {
    workers::block_on(async {
        let (handler, blockstore, _bus) = make_handler_with_schema_and_bus().await;
        let collection = handler
            .db()
            .find_collection_by_id(users_collection_id())
            .unwrap()
            .expect("users collection should exist");

        let mut doc = Document::new(collection.schema_arc());
        doc.set("name", NormalValue::String("John".to_string()))
            .unwrap();
        doc.set_collection_version_id(users_version_id());

        let (doc_id, _doc_short_id, local_blocks) =
            create_doc_locally(&handler, &collection, &mut doc).await;
        let doc_id_str = doc_id.to_string();

        let build_update =
            |name: &str, priority: u64, field_heads: Vec<Cid>, composite_heads: Vec<Cid>| {
                let mut data = Vec::new();
                ciborium::into_writer(&NormalValue::String(name.to_string()), &mut data).unwrap();
                let field_payload = LwwDeltaPayload {
                    field_name: "name".to_string(),
                    collection_version_id: users_version_id().to_string(),
                    priority,
                    data,
                };
                let field_block = Block::new(CrdtDelta::Lww(field_payload), field_heads, vec![]);
                let field_cid = field_block.generate_cid().unwrap();
                let field_data = field_block.to_dag_cbor().unwrap();

                let composite_payload = CompositeDeltaPayload {
                    collection_version_id: users_version_id().to_string(),
                    priority,
                    status: 1,
                };
                let composite_block = Block::new(
                    CrdtDelta::Composite(composite_payload.clone()),
                    composite_heads,
                    vec![DAGLink::new("name", field_cid)],
                );
                let composite_cid = composite_block.generate_cid().unwrap();
                let composite_data = composite_block.to_dag_cbor().unwrap();

                (
                    field_cid,
                    field_data,
                    composite_cid,
                    composite_block,
                    composite_payload,
                    composite_data,
                )
            };

        let (
            parent_field_cid,
            parent_field_data,
            parent_cid,
            _parent_block,
            _parent_payload,
            parent_data,
        ) = build_update(
            "Shahzad",
            2,
            local_blocks.field_cids.clone(),
            vec![local_blocks.cid],
        );
        blockstore
            .put(&parent_field_cid, &parent_field_data)
            .await
            .unwrap();
        blockstore.put(&parent_cid, &parent_data).await.unwrap();

        let (child_field_cid, child_field_data, child_cid, child_block, child_payload, child_data) =
            build_update("Chris", 3, vec![parent_field_cid], vec![parent_cid]);
        blockstore
            .put(&child_field_cid, &child_field_data)
            .await
            .unwrap();
        blockstore.put(&child_cid, &child_data).await.unwrap();

        let metadata = BlockMetadata::normal(
            &doc_id_str,
            users_collection_id(),
            "did:key:z6MkrCompositeParentReplay",
            None,
            false,
        );
        let outcome = handler
            .process_composite_delta(
                &child_cid,
                &child_block,
                &child_payload,
                &metadata,
                false,
                0,
            )
            .await
            .unwrap();
        assert_eq!(outcome, MergeOutcome::Merged);

        let txn = handler.db().new_txn(true).await.unwrap();
        let (head_keys, doc_short_id) = {
            let headstore = txn.headstore().unwrap();
            let systemstore = txn.systemstore().unwrap();
            let doc_short_id = db::docid::map::get_doc_ref(&systemstore, &doc_id_str)
                .await
                .unwrap()
                .expect("merged doc has a short-ID mapping")
                .doc_short_id;
            let mut iter = db::block::heads::document::iterator(
                &headstore,
                storage::corekv::IterOptions::new().with_prefix(
                    storage::keys::headstore::HeadstoreDocKey::field_prefix(doc_short_id, "name"),
                ),
            )
            .await
            .unwrap();
            let mut keys = Vec::new();
            while let Some(pair) = iter.next().await.unwrap() {
                keys.push(pair.key);
            }
            iter.close().await.unwrap();
            (keys, doc_short_id)
        };
        txn.force_discard().unwrap();

        assert_eq!(
            head_keys,
            vec![storage::keys::headstore::HeadstoreDocKey::new(
                doc_short_id,
                "name",
                child_field_cid
            )
            .bytes()]
        );
    })
    .unwrap()
}

#[test]
fn deep_composite_parent_chain_merges_on_worker_stack() {
    workers::block_on(async {
        let (handler, blockstore, _bus) = make_handler_with_schema_and_bus().await;
        let collection = handler
            .db()
            .find_collection_by_id(users_collection_id())
            .unwrap()
            .expect("users collection should exist");

        let mut doc = Document::new(collection.schema_arc());
        doc.set("name", NormalValue::String("initial".to_string()))
            .unwrap();
        doc.set_collection_version_id(users_version_id());

        let (doc_id, _doc_short_id, local_blocks) =
            create_doc_locally(&handler, &collection, &mut doc).await;
        let doc_id_str = doc_id.to_string();
        let mut field_heads = local_blocks.field_cids;
        let mut composite_heads = vec![local_blocks.cid];
        let mut latest = None;

        for priority in 2..=257 {
            let name = format!("name-{priority}");
            let mut data = Vec::new();
            ciborium::into_writer(&NormalValue::String(name), &mut data).unwrap();
            let field_block = Block::new(
                CrdtDelta::Lww(LwwDeltaPayload {
                    field_name: "name".to_string(),
                    collection_version_id: users_version_id().to_string(),
                    priority,
                    data,
                }),
                field_heads,
                vec![],
            );
            let field_cid = field_block.generate_cid().unwrap();
            blockstore
                .put(&field_cid, &field_block.to_dag_cbor().unwrap())
                .await
                .unwrap();

            let payload = CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority,
                status: 1,
            };
            let composite_block = Block::new(
                CrdtDelta::Composite(payload.clone()),
                composite_heads,
                vec![DAGLink::new("name", field_cid)],
            );
            let composite_cid = composite_block.generate_cid().unwrap();
            blockstore
                .put(&composite_cid, &composite_block.to_dag_cbor().unwrap())
                .await
                .unwrap();

            field_heads = vec![field_cid];
            composite_heads = vec![composite_cid];
            latest = Some((composite_cid, composite_block, payload));
        }

        let (latest_cid, latest_block, latest_payload) = latest.expect("chain is not empty");
        let (handler, outcome) = workers::spawn(
            Some(crate::common::worker_io::pool()),
            "test",
            move || async move {
                let metadata = BlockMetadata::normal(
                    &doc_id_str,
                    users_collection_id(),
                    "did:key:z6MkrDeepCompositeReplay",
                    None,
                    false,
                );
                let outcome = handler
                    .process_composite_delta(
                        &latest_cid,
                        &latest_block,
                        &latest_payload,
                        &metadata,
                        false,
                        0,
                    )
                    .await
                    .unwrap();
                (handler, outcome)
            },
        )
        .unwrap()
        .await
        .expect("composite merge task should not overflow its worker stack");
        assert_eq!(outcome, MergeOutcome::Merged);

        let stored = {
            let txn = handler.db().new_txn(true).await.unwrap();
            let stored = {
                let datastore = txn.datastore().unwrap();
                let systemstore = txn.systemstore().unwrap();
                collection
                    .get_by_doc_id(&datastore, &systemstore, &doc_id)
                    .await
                    .unwrap()
                    .expect("document should exist")
            };
            txn.force_discard().unwrap();
            stored
        };
        assert_eq!(
            stored.get("name"),
            Some(&NormalValue::String("name-257".to_string()))
        );
    })
    .unwrap()
}

#[test]
fn deep_collection_parent_chain_merges_on_worker_stack() {
    workers::block_on(async {
        let (handler, blockstore, _bus) = make_handler_with_schema_and_bus().await;
        let mut heads = Vec::new();
        let mut latest = None;

        for priority in 1..=256 {
            let payload = CollectionDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority,
            };
            let block = Block::new(CrdtDelta::Collection(payload.clone()), heads, vec![]);
            let cid = block.generate_cid().unwrap();
            blockstore
                .put(&cid, &block.to_dag_cbor().unwrap())
                .await
                .unwrap();
            heads = vec![cid];
            latest = Some((cid, block, payload));
        }

        let (latest_cid, latest_block, latest_payload) = latest.expect("chain is not empty");
        let (handler, outcome) = workers::spawn(
            Some(crate::common::worker_io::pool()),
            "test",
            move || async move {
                let metadata = BlockMetadata::normal(
                    "collection-chain",
                    users_collection_id(),
                    "did:key:z6MkrDeepCollectionReplay",
                    None,
                    false,
                );
                let outcome = handler
                    .process_collection_delta(
                        &latest_cid,
                        &latest_block,
                        &latest_payload,
                        &metadata,
                        0,
                    )
                    .await
                    .unwrap();
                (handler, outcome)
            },
        )
        .unwrap()
        .await
        .expect("collection merge task should not overflow its worker stack");

        assert!(outcome.is_terminal_skip());
        assert_eq!(handler.merged_collections().len(), 256);
    })
    .unwrap()
}

#[test]
fn composite_access_denial_does_not_mark_unreadable_linked_counter_merged() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_counter_schema().await;
        handler.set_kms(Arc::new(StubKms::access_denied()));

        let encryption = Encryption::new(b"wrong-key".to_vec());
        let encryption_cid = encryption.generate_cid().unwrap();
        let encryption_data = encryption.to_dag_cbor().unwrap();
        blockstore
            .put(&encryption_cid, &encryption_data)
            .await
            .unwrap();

        let field_payload = CounterDeltaPayload {
            field_name: "score".to_string(),
            collection_version_id: counters_version_id().to_string(),
            priority: 1,
            data: b"not-a-valid-encrypted-counter".to_vec(),
            nonce: 777,
        };
        let field_block = Block {
            delta: CrdtDelta::Counter(field_payload),
            heads: None,
            links: None,
            encryption: Some(encryption_cid),
            signature: None,
            no_owner: false,
        };
        let field_cid = field_block.generate_cid().unwrap();
        let field_block_data = field_block.to_dag_cbor().unwrap();
        blockstore.put(&field_cid, &field_block_data).await.unwrap();

        let composite_payload = CompositeDeltaPayload {
            collection_version_id: counters_version_id().to_string(),
            priority: 1,
            status: 0,
        };
        let composite_block = Block {
            delta: CrdtDelta::Composite(composite_payload.clone()),
            heads: None,
            links: Some(vec![DAGLink::new("score", field_cid)]),
            encryption: None,
            signature: None,
            no_owner: false,
        };
        let composite_cid = composite_block.generate_cid().unwrap();
        let doc_id = db::block::builder::derive_doc_id(&composite_cid);

        let metadata = BlockMetadata::normal(
            &doc_id,
            counters_collection_id(),
            "did:key:z6MkrCompositeEncryptedSkip",
            None,
            false,
        );

        let outcome = handler
            .process_composite_delta(
                &composite_cid,
                &composite_block,
                &composite_payload,
                &metadata,
                false,
                0,
            )
            .await
            .unwrap();

        assert_eq!(outcome, MergeOutcome::Merged);
        assert!(
        !blockstore.is_merged(&field_cid).await.unwrap(),
        "linked field block should stay unmerged when decryption fails and the field is skipped"
    );
        let txn = handler.db().new_txn(true).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        let doc_short_id = db::docid::map::get_doc_ref(&systemstore, &doc_id)
            .await
            .unwrap()
            .unwrap()
            .doc_short_id;
        for owned_cid in [field_cid, encryption_cid] {
            assert_eq!(
                db::docid::map::get_doc_ids_for_block(&systemstore, &owned_cid.to_string(),)
                    .await
                    .unwrap(),
                vec![doc_id.clone()]
            );
        }
        let headstore = txn.headstore().unwrap();
        assert!(!headstore
            .has(&storage::keys::HeadstorePriorityKey::new(doc_short_id, 1, field_cid).bytes())
            .await
            .unwrap());
    })
    .unwrap()
}

enum StubKmsResponse {
    Key([u8; 32]),
    AccessDenied,
    UnavailableThenKey([u8; 32]),
}

struct StubKms {
    response: StubKmsResponse,
    calls: std::sync::atomic::AtomicUsize,
    contexts: kovan::Atom<Vec<(Option<String>, Option<String>)>>,
}

impl StubKms {
    fn fixed_key(key: [u8; 32]) -> Self {
        Self {
            response: StubKmsResponse::Key(key),
            calls: std::sync::atomic::AtomicUsize::new(0),
            contexts: kovan::Atom::new(Vec::new()),
        }
    }

    fn access_denied() -> Self {
        Self {
            response: StubKmsResponse::AccessDenied,
            calls: std::sync::atomic::AtomicUsize::new(0),
            contexts: kovan::Atom::new(Vec::new()),
        }
    }

    fn unavailable_then_key(key: [u8; 32]) -> Self {
        Self {
            response: StubKmsResponse::UnavailableThenKey(key),
            calls: std::sync::atomic::AtomicUsize::new(0),
            contexts: kovan::Atom::new(Vec::new()),
        }
    }
}

#[async_trait]
impl kms::KmsService for StubKms {
    async fn get_keys(
        &self,
        context: &kms::RequestContext,
        cids: &[kms::EncryptionCid],
    ) -> kms::Result<kms::KeyResults> {
        let recorded = (
            context.user_identity().map(ToString::to_string),
            context.explicit_replay_capability().map(str::to_owned),
        );
        self.contexts.rcu(|contexts| {
            let mut next = contexts.clone();
            next.push(recorded.clone());
            next
        });
        let (results, tx) = kms::KeyResults::new(cids.len().max(1));
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match &self.response {
            StubKmsResponse::Key(key) => {
                for cid in cids {
                    let _ = tx.send(Ok((*cid, *key))).await;
                }
            }
            StubKmsResponse::AccessDenied => {
                let _ = tx
                    .send(Err(kms::Error::AccessDenied {
                        reason: "test policy denied".into(),
                        source: None,
                    }))
                    .await;
            }
            StubKmsResponse::UnavailableThenKey(_) if call == 0 => {
                let _ = tx.send(Err(kms::Error::KeyUnavailable)).await;
            }
            StubKmsResponse::UnavailableThenKey(key) => {
                for cid in cids {
                    let _ = tx.send(Ok((*cid, *key))).await;
                }
            }
        }
        drop(tx);
        Ok(results)
    }

    async fn generate_key(
        &self,
        _: &kms::RequestContext,
        _: kms::KeyScope,
    ) -> kms::Result<(kms::EncryptionCid, [u8; 32])> {
        Err(kms::Error::Unsupported("stub"))
    }

    async fn serve_request(
        &self,
        _: kms::PeerIdentity,
        _: kms::FetchEncryptionKeyRequest,
    ) -> kms::Result<kms::FetchEncryptionKeyReply> {
        Err(kms::Error::Unsupported("stub"))
    }
}

#[test]
fn composite_kms_unavailable_rolls_back_and_retries() {
    workers::block_on(async {
        let (handler, blockstore, _bus) = make_handler_with_schema_and_bus().await;
        let key = [7u8; 32];
        handler.set_kms(Arc::new(StubKms::unavailable_then_key(key)));

        let mut plaintext = Vec::new();
        ciborium::into_writer(&NormalValue::String("Alice".to_string()), &mut plaintext).unwrap();
        let (ciphertext, _) =
            crypto::encryption::aes::encrypt_aes(&plaintext, &key, &[], true).unwrap();

        let encryption = Encryption::new(key.to_vec());
        let encryption_cid = encryption.generate_cid().unwrap();
        blockstore
            .put(&encryption_cid, &encryption.to_dag_cbor().unwrap())
            .await
            .unwrap();

        let field_block = Block {
            delta: CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "name".to_string(),
                collection_version_id: users_version_id().to_string(),
                priority: 1,
                data: ciphertext,
            }),
            heads: None,
            links: None,
            encryption: Some(encryption_cid),
            signature: None,
            no_owner: false,
        };
        let field_cid = field_block.generate_cid().unwrap();
        blockstore
            .put(&field_cid, &field_block.to_dag_cbor().unwrap())
            .await
            .unwrap();

        let composite_payload = CompositeDeltaPayload {
            collection_version_id: users_version_id().to_string(),
            priority: 1,
            status: 0,
        };
        let composite_block = Block {
            delta: CrdtDelta::Composite(composite_payload.clone()),
            heads: None,
            links: Some(vec![DAGLink::new("name", field_cid)]),
            encryption: None,
            signature: None,
            no_owner: false,
        };
        let composite_cid = composite_block.generate_cid().unwrap();
        let doc_id = db::block::builder::derive_doc_id(&composite_cid);
        let metadata = BlockMetadata::normal(
            &doc_id,
            users_collection_id(),
            "did:key:z6MkrKmsTimeoutRetry",
            None,
            false,
        );

        let first = handler
            .process_composite_delta(
                &composite_cid,
                &composite_block,
                &composite_payload,
                &metadata,
                false,
                0,
            )
            .await;
        assert!(matches!(
            first.map_err(MergeError::from),
            Err(MergeError::Kms(kms::Error::KeyUnavailable))
        ));

        {
            let txn = handler.db().new_txn(true).await.unwrap();
            let systemstore = txn.systemstore().unwrap();
            assert!(db::docid::map::get_doc_ref(&systemstore, &doc_id)
                .await
                .unwrap()
                .is_none());
        }

        let outcome = handler
            .process_composite_delta(
                &composite_cid,
                &composite_block,
                &composite_payload,
                &metadata,
                false,
                0,
            )
            .await
            .unwrap();
        assert_eq!(outcome, MergeOutcome::Merged);

        let collection = handler
            .db()
            .find_collection_by_id(users_collection_id())
            .unwrap()
            .unwrap();
        let txn = handler.db().new_txn(true).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        let doc_ref = db::docid::map::get_doc_ref(&systemstore, &doc_id)
            .await
            .unwrap()
            .expect("successful retry registers document identity");
        let datastore = txn.datastore().unwrap();
        let stored = collection
            .get_with_datastore_include_deleted(
                &datastore,
                doc_ref.doc_short_id,
                &DocID::from_string(&doc_id).unwrap(),
                false,
            )
            .await
            .unwrap()
            .expect("successful retry materializes document")
            .0;
        assert_eq!(
            stored.get("name"),
            Some(&NormalValue::String("Alice".to_string()))
        );
    })
    .unwrap()
}

#[test]
fn dek_prefetch_can_restart_after_completion() {
    workers::block_on(async {
        let (handler, _blockstore) = make_handler();
        let kms = Arc::new(StubKms::unavailable_then_key([7u8; 32]));
        handler.set_kms(kms.clone());
        let enc_cid = Encryption::new(vec![7u8; 32]).generate_cid().unwrap();
        let metadata = BlockMetadata::normal(
            "bafyreic6n5r4s3gjg6wdfbts6ijx6hnqc6qkver5msv2qzuqchh2u6w6sm",
            users_collection_id(),
            "did:key:z6MkrKmsPrefetchRetry",
            None,
            false,
        );

        for expected_calls in 1..=2 {
            handler.spawn_dek_prefetch(enc_cid, &metadata);
            timeout(Duration::from_secs(1), async {
                loop {
                    let calls = kms.calls.load(std::sync::atomic::Ordering::SeqCst);
                    let finished = !handler.prefetched_dek_cids().contains_key(&enc_cid);
                    if calls == expected_calls && finished {
                        break;
                    }
                    workers::yield_now().await;
                }
            })
            .await
            .expect("DEK prefetch should complete");
        }
    })
    .unwrap()
}

#[test]
fn decrypt_block_data_routes_through_kms_when_set() {
    workers::block_on(async {
        let (handler, _blockstore) = make_handler();

        // Encrypt a payload with a known key; nonce is prepended to ciphertext.
        let key = [7u8; 32];
        let plaintext = b"kms-routed plaintext".to_vec();
        let (ciphertext, _nonce) =
            crypto::encryption::aes::encrypt_aes(&plaintext, &key, &[], true).unwrap();

        // Arbitrary CID — the KMS resolves it without touching the encstore.
        let enc_cid =
            Cid::try_from("bafyreidykglsfhoixmivffc5uwhcgshx4j465xwqntbmu43nb2dzqwfvae").unwrap();

        handler.set_kms(Arc::new(StubKms::fixed_key(key)));

        let decrypted = handler
            .decrypt_block_data(&ciphertext, Some(&enc_cid), None)
            .await
            .expect("kms-keyed decryption should succeed");
        assert_eq!(decrypted, plaintext);
    })
    .unwrap()
}

#[test]
fn merge_attempt_resolves_dek_outside_attempt_and_reuses_it() {
    workers::block_on(async {
        let (handler, blockstore, _) = make_handler_with_schema_and_bus().await;
        let key = [17u8; 32];
        let encryption = Encryption::new(key.to_vec());
        let encryption_cid = encryption.generate_cid().unwrap();
        blockstore
            .put(&encryption_cid, &encryption.to_dag_cbor().unwrap())
            .await
            .unwrap();

        let mut plaintext = Vec::new();
        ciborium::into_writer(&NormalValue::String("prepared DEK".into()), &mut plaintext).unwrap();
        let (ciphertext, _) =
            crypto::encryption::aes::encrypt_aes(&plaintext, &key, &[], true).unwrap();
        let field_block = Block::new_with_options(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "name".into(),
                collection_version_id: users_version_id().to_string(),
                priority: 1,
                data: ciphertext,
            }),
            vec![],
            vec![],
            Some(encryption_cid),
            None,
        );
        let field_cid = field_block.generate_cid().unwrap();
        blockstore
            .put(&field_cid, &field_block.to_dag_cbor().unwrap())
            .await
            .unwrap();

        let composite_block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![DAGLink::new("name", field_cid)],
        );
        let composite_cid = composite_block.generate_cid().unwrap();
        let composite_data = composite_block.to_dag_cbor().unwrap();
        let doc_id = db::block::builder::derive_doc_id(&composite_cid);
        let metadata = BlockMetadata::normal(
            &doc_id,
            users_collection_id(),
            "did:key:z6MkrPreparedMergeDek",
            None,
            false,
        );

        let kms = Arc::new(StubKms::fixed_key(key));
        handler.set_kms(kms.clone());
        let outcome = handler
            .handle_block(&composite_cid, &composite_data, metadata)
            .await
            .unwrap();

        assert_eq!(outcome, MergeOutcome::Merged);
        assert_eq!(kms.calls.load(Ordering::SeqCst), 1);
    })
    .unwrap()
}

#[test]
fn batch_merge_prepares_deks_outside_attempts_per_authorization_context() {
    workers::block_on(async {
        let (handler, blockstore, _) = make_handler_with_schema_and_bus().await;
        let key = [29u8; 32];
        let encryption_cid = Encryption::new(key.to_vec()).generate_cid().unwrap();
        let mut blocks = Vec::new();
        let contexts = [
            (
                "did:key:z6MksQ6mYqY1YxR4KQ2NW6y6x8vJrNs2LEd8w5pYxHw3rroA",
                "capability-a",
                "Alice",
            ),
            (
                "did:key:z6MkwQm1zZ1p9raM2AfU4vX9y1Aq5PEYB9H9n1tFoZT3zh7T",
                "capability-b",
                "Bob",
            ),
        ];
        for (creator, capability, value) in contexts {
            let mut plaintext = Vec::new();
            ciborium::into_writer(&NormalValue::String(value.into()), &mut plaintext).unwrap();
            let (ciphertext, _) =
                crypto::encryption::aes::encrypt_aes(&plaintext, &key, &[], true).unwrap();
            let field = Block::new_with_options(
                CrdtDelta::Lww(LwwDeltaPayload {
                    field_name: "name".into(),
                    collection_version_id: users_version_id().to_string(),
                    priority: 1,
                    data: ciphertext,
                }),
                vec![],
                vec![],
                Some(encryption_cid),
                None,
            );
            let field_cid = field.generate_cid().unwrap();
            blockstore
                .put(&field_cid, &field.to_dag_cbor().unwrap())
                .await
                .unwrap();
            let composite = Block::new(
                CrdtDelta::Composite(CompositeDeltaPayload {
                    collection_version_id: users_version_id().to_string(),
                    priority: 1,
                    status: 1,
                }),
                vec![],
                vec![DAGLink::new("name", field_cid)],
            );
            let cid = composite.generate_cid().unwrap();
            let doc_id = db::block::builder::derive_doc_id(&cid);
            blockstore
                .put(&cid, &composite.to_dag_cbor().unwrap())
                .await
                .unwrap();
            blocks.push(MergeBlock {
                cid,
                block_data: composite.to_dag_cbor().unwrap().into(),
                doc_id,
                collection_id: users_collection_id().to_string(),
                creator: creator.into(),
                sender_peer: None,
                is_explicit_replicator: true,
                explicit_replay_authorization: Some(ExplicitReplayAuthorization {
                    source_peer_id: "source-peer".into(),
                    target_peer_id: "target-peer".into(),
                    collection_id: users_collection_id().to_string(),
                    authorizer_did: creator.into(),
                    expires_at: u64::MAX,
                    capability: Some(capability.into()),
                }),
                verified_creator: None,
            });
        }

        let kms = Arc::new(StubKms::fixed_key(key));
        handler.set_kms(kms.clone());
        let outcomes = handler.handle_block_batch(&blocks).await;

        assert!(matches!(
            outcomes.as_slice(),
            [Ok(MergeOutcome::Merged), Ok(MergeOutcome::Merged)]
        ));
        assert_eq!(
        kms.calls.load(Ordering::SeqCst),
        2,
        "the same encryption CID must be fetched separately for each block authorization context"
    );
        let recorded = kms.contexts.load();
        assert!(recorded.contains(&(Some(contexts[0].0.into()), Some(contexts[0].1.into()))));
        assert!(recorded.contains(&(Some(contexts[1].0.into()), Some(contexts[1].1.into()))));
    })
    .unwrap()
}

#[test]
fn decrypt_block_data_treats_wrong_kms_key_as_retryable() {
    workers::block_on(async {
        let (handler, _blockstore) = make_handler();
        let correct_key = [7u8; 32];
        let wrong_key = [8u8; 32];
        let plaintext = b"secret field value";
        let (ciphertext, _) =
            crypto::encryption::aes::encrypt_aes(plaintext, &correct_key, &[], true).unwrap();
        let enc_cid = Encryption::new(correct_key.to_vec())
            .generate_cid()
            .unwrap();
        handler.set_kms(Arc::new(StubKms::fixed_key(wrong_key)));

        let result = handler
            .decrypt_block_data(&ciphertext, Some(&enc_cid), None)
            .await;

        assert!(matches!(
            result.map_err(MergeError::from),
            Err(MergeError::Kms(kms::Error::Crypto(_)))
        ));
    })
    .unwrap()
}

#[test]
fn decrypt_block_data_no_kms_no_cid_passthrough() {
    workers::block_on(async {
        let (handler, _blockstore) = make_handler();
        let data = b"plaintext".to_vec();
        let out = handler.decrypt_block_data(&data, None, None).await.unwrap();
        assert_eq!(out, data);
    })
    .unwrap()
}

async fn make_handler_with_unique_index_schema() -> (DbMergeHandler, Arc<DefraBlockstore>) {
    let (handler, blockstore, _) = make_handler_with_unique_index_schema_and_bus().await;
    (handler, blockstore)
}

async fn make_handler_with_unique_index_schema_and_bus(
) -> (DbMergeHandler, Arc<DefraBlockstore>, Arc<dyn events::Bus>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let mut db = DB::from_arc(store.clone()).unwrap();
    let bus: Arc<dyn events::Bus> = Arc::new(events::ChannelBus::new());
    db.set_event_bus(bus.clone());
    let db = Arc::new(db);

    db.add_collection(&defra_core::RequestContext::ambient(), SESSIONS_SDL)
        .await
        .unwrap();

    let blockstore = Arc::new(DefraBlockstore::new(store, false));
    let handler = DbMergeHandler::new(db, blockstore.clone());
    (handler, blockstore, bus)
}

/// The deterministic pick is reported as an event naming both documents, so
/// an application can reconcile the unindexed one (#1996).
#[test]
fn unique_index_twin_conflict_publishes_the_pick() {
    workers::block_on(async {
        let (handler, blockstore, bus) = make_handler_with_unique_index_schema_and_bus().await;
        let mut conflicts = bus.subscribe(&[events::EventName::UniqueIndexConflict]);

        let mut doc_ids = Vec::new();
        for (name, peer) in [
            ("Alice", "did:key:z6MkrSessionA"),
            ("Bob", "did:key:z6MkrSessionB"),
        ] {
            let mut doc = Document::new(sessions_collection());
            doc.set("name", NormalValue::String(name.to_string()))
                .unwrap();
            doc.set("session_id", NormalValue::String("dup-session".to_string()))
                .unwrap();
            let built = db::block::builder::build_blocks_from_document(
                &storage::Crdts::default(),
                &doc,
                &sessions_collection(),
                &blockstore,
            )
            .await
            .unwrap();
            let metadata =
                BlockMetadata::normal(&built.doc_id, sessions_collection_id(), peer, None, false);
            let outcome = handler
                .handle_block(&built.cid, &built.block, metadata)
                .await
                .unwrap();
            assert_eq!(outcome, MergeOutcome::Merged);
            doc_ids.push(built.doc_id);
        }
        doc_ids.sort();

        let message = workers::timeout(std::time::Duration::from_secs(5), conflicts.recv())
            .await
            .expect("conflict event")
            .expect("subscription open");
        let conflict = message.as_unique_index_conflict().expect("conflict data");
        assert_eq!(conflict.index, "idx_session_id_unique");
        assert_eq!(conflict.winner_doc_id, doc_ids[0]);
        assert_eq!(conflict.unindexed_doc_id, doc_ids[1]);
        assert!(conflicts.try_recv().is_err(), "one conflict, one event");
    })
    .unwrap()
}

/// #1128 composed with #1126: a replicated composite merge that trips a
/// LIVE twin unique-index conflict (two distinct, both-alive documents
/// racing the same unique value) no longer classifies as
/// `MergeOutcome::Rejected`. #1126's merge-path index maintenance
/// (`on_document_create_merge`/`on_document_update_merge`) resolves this
/// deterministically — smallest docID wins the index entry — instead of
/// erroring, because a CRDT merge cannot preserve cross-replica
/// uniqueness and failing here wedged the document's forward history in
/// permanent retry on both replicas (#1111). Both documents persist;
/// the classification seam in `composite_persist.rs` remains as
/// defense-in-depth for the degenerate arms that `on_document_*_merge`
/// still errors on (see
/// `remote_composite_merge_with_corrupted_unique_index_entry_is_rejected`
/// below).
#[test]
fn remote_composite_merge_with_unique_index_twin_conflict_merges_via_canonical_pick() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_unique_index_schema().await;
        let collection = handler
            .db()
            .find_collection_by_id(sessions_collection_id())
            .unwrap()
            .expect("sessions collection should exist");

        // Doc A: first writer of session_id="dup-session" — merges cleanly.
        let mut doc_a = Document::new(collection.schema_arc());
        doc_a
            .set("name", NormalValue::String("Alice".to_string()))
            .unwrap();
        doc_a
            .set("session_id", NormalValue::String("dup-session".to_string()))
            .unwrap();
        let result_a = db::block::builder::build_blocks_from_document(
            &storage::Crdts::default(),
            &doc_a,
            &sessions_collection(),
            &blockstore,
        )
        .await
        .unwrap();
        let doc_a_id = DocID::from_string(&result_a.doc_id).unwrap();
        let metadata_a = BlockMetadata::normal(
            &result_a.doc_id,
            sessions_collection_id(),
            "did:key:z6MkrSessionA",
            None,
            false,
        );
        let outcome_a = handler
            .handle_block(&result_a.cid, &result_a.block, metadata_a)
            .await
            .expect("first writer of the unique value should merge");
        assert_eq!(outcome_a, MergeOutcome::Merged);

        // Doc B: distinct document content (different name => different doc_id
        // and CID), but the SAME session_id — a genuine cross-document live
        // unique conflict, exactly what a replicated push can carry. #1126
        // converges this instead of rejecting it.
        let mut doc_b = Document::new(collection.schema_arc());
        doc_b
            .set("name", NormalValue::String("Bob".to_string()))
            .unwrap();
        doc_b
            .set("session_id", NormalValue::String("dup-session".to_string()))
            .unwrap();
        let result_b = db::block::builder::build_blocks_from_document(
            &storage::Crdts::default(),
            &doc_b,
            &sessions_collection(),
            &blockstore,
        )
        .await
        .unwrap();
        let doc_b_id = DocID::from_string(&result_b.doc_id).unwrap();
        let metadata_b = BlockMetadata::normal(
            &result_b.doc_id,
            sessions_collection_id(),
            "did:key:z6MkrSessionB",
            None,
            false,
        );
        let outcome_b = handler
            .handle_block(&result_b.cid, &result_b.block, metadata_b)
            .await;

        assert!(
            matches!(outcome_b, Ok(MergeOutcome::Merged)),
            "a live twin unique conflict on a replicated merge must converge via \
             #1126's canonical pick, not classify as Rejected: {:?}",
            outcome_b
        );

        handler
            .db()
            .materialize_collection("Sessions")
            .await
            .expect("reindexing must preserve the merge-time canonical unique winner");

        let txn = handler.db().new_txn(true).await.unwrap();
        let datastore = txn.datastore().unwrap();
        let systemstore = txn.systemstore().unwrap();
        let index_manager = IndexManager::from_collection(
            collection.resolved_root_id(),
            collection.schema(),
            &crdt::Crdts::default(),
        )
        .unwrap();
        let mut entries = index_manager
            .get_index("idx_session_id_unique")
            .unwrap()
            .get(
                &datastore,
                &[NormalValue::String("dup-session".to_string())],
            )
            .await
            .unwrap();
        let entries = entries.collect_all().await.unwrap();
        assert_eq!(entries.len(), 1);
        let indexed_doc_id = db::docid::map::get_doc_id(&systemstore, entries[0].doc_short_id)
            .await
            .unwrap();
        assert_eq!(
            indexed_doc_id,
            Some(std::cmp::min(doc_a_id.to_string(), doc_b_id.to_string()))
        );

        // Both documents persist — the CRDT merge never drops data, even
        // though only the deterministic winner keeps the index entry.
        assert!(
            read_session_doc(&handler, &collection, &doc_a_id)
                .await
                .is_some(),
            "doc A must remain readable after the twin conflict converges"
        );
        assert!(
            read_session_doc(&handler, &collection, &doc_b_id)
                .await
                .is_some(),
            "doc B must remain readable after the twin conflict converges"
        );
    })
    .unwrap()
}

/// #1128 composed with #1126: #1126's merge-path resolution heals the
/// common live-twin case (above), but its degenerate arms — reached when
/// `UniqueIndex::conflicting_doc_id` cannot identify a holder for a key
/// it just observed as present — still propagate
/// `storage::corekv::Error::UniqueConstraintViolation` unchanged. That is
/// internal index-state inconsistency (damaged data), not a live
/// conflict a deterministic pick can resolve, so it must still classify
/// as `MergeOutcome::Rejected` rather than retrying forever. This test
/// exercises the code path end-to-end (the merge disposition is real
/// production code), but the precondition (key-present/value-empty unique
/// entry) is synthetic corruption not producible by current write paths;
/// the test proves the seam exists, not that the state occurs in production.
#[test]
fn remote_composite_merge_with_corrupted_unique_index_entry_is_rejected() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_unique_index_schema().await;
        let collection = handler
            .db()
            .find_collection_by_id(sessions_collection_id())
            .unwrap()
            .expect("sessions collection should exist");

        corrupt_unique_index_entry(&handler, &collection, "dup-session").await;

        let mut doc = Document::new(collection.schema_arc());
        doc.set("name", NormalValue::String("Alice".to_string()))
            .unwrap();
        doc.set("session_id", NormalValue::String("dup-session".to_string()))
            .unwrap();
        let result = db::block::builder::build_blocks_from_document(
            &storage::Crdts::default(),
            &doc,
            &sessions_collection(),
            &blockstore,
        )
        .await
        .unwrap();
        let metadata = BlockMetadata::normal(
            &result.doc_id,
            sessions_collection_id(),
            "did:key:z6MkrSessionA",
            None,
            false,
        );
        let outcome = handler
            .handle_block(&result.cid, &result.block, metadata)
            .await;

        match outcome {
            Ok(MergeOutcome::Rejected { reason }) => {
                assert!(
                    !reason.is_empty(),
                    "rejection reason should carry the typed violation detail"
                );
            }
            other => panic!(
                "a corrupted unique-index entry (degenerate arm, #1126 cannot heal) \
                 must classify as Ok(MergeOutcome::Rejected), not {:?}",
                other
            ),
        }
    })
    .unwrap()
}

// The pure discrimination between a deterministic unique violation and
// any other `db::index::Error` (including other storage failures, which
// must keep surfacing as `Err` so the caller retries) is independent of
// collection/store state, so it is additionally covered directly at the
// classification seam: see `composite_persist::classify_tests`
// (`non_unique_storage_error_is_not_classified`,
// `non_storage_index_error_is_not_classified`).

async fn build_session_merge_block(
    blockstore: &Arc<DefraBlockstore>,
    name: &str,
    session_id: &str,
) -> (MergeBlock, DocID) {
    let mut doc = Document::new(sessions_collection());
    doc.set("name", NormalValue::String(name.to_string()))
        .unwrap();
    doc.set("session_id", NormalValue::String(session_id.to_string()))
        .unwrap();
    let result = db::block::builder::build_blocks_from_document(
        &storage::Crdts::default(),
        &doc,
        &sessions_collection(),
        blockstore,
    )
    .await
    .unwrap();
    let doc_id = DocID::from_string(&result.doc_id).unwrap();
    let merge_block = MergeBlock {
        cid: result.cid,
        block_data: result.block,
        doc_id: result.doc_id,
        collection_id: sessions_collection_id().to_string(),
        creator: format!("did:key:z6MkrSession{name}"),
        sender_peer: Some("peer1".to_string()),
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
        verified_creator: None,
    };
    (merge_block, doc_id)
}

async fn read_session_doc(
    handler: &DbMergeHandler,
    collection: &Collection,
    doc_id: &DocID,
) -> Option<Document> {
    let txn = handler.db().new_txn(true).await.unwrap();
    let doc = {
        let datastore = txn.datastore().unwrap();
        let systemstore = txn.systemstore().unwrap();
        collection
            .get_by_doc_id(&datastore, &systemstore, doc_id)
            .await
            .unwrap()
    };
    txn.force_discard().unwrap();
    doc
}

/// Corrupt the `idx_session_id_unique` unique index (id=1, see
/// `make_handler_with_unique_index_schema`) with an entry whose key is
/// present but whose value is empty. `UniqueIndex::save()` treats
/// key-presence alone as a violation regardless of value content, while
/// `conflicting_doc_id()` only reports a holder for a non-empty value —
/// so a merge that targets `session_id` afterward trips the degenerate
/// arm in `save_healing_stale_unique`/`save_resolving_unique_conflict`
/// (#1126) that #1128's classification seam still converts to
/// `MergeOutcome::Rejected`, rather than the live-twin case #1126 now
/// resolves deterministically.
async fn corrupt_unique_index_entry(
    handler: &DbMergeHandler,
    collection: &Collection,
    session_id: &str,
) {
    let short_id = collection.resolved_root_id();
    let corrupted_key = storage::keys::IndexDataStoreKey::new(
        short_id,
        1,
        vec![storage::keys::IndexedField::new(
            NormalValue::String(session_id.to_string()),
            false,
        )],
    )
    .try_bytes()
    .unwrap();
    let write_txn = handler.db().new_txn(false).await.unwrap();
    {
        let datastore = write_txn.datastore().unwrap();
        datastore.set(&corrupted_key, &[]).await.unwrap();
    }
    write_txn.commit().await.unwrap();
}

/// Batch path of the #1128 classification: a unique-index violation is
/// detected AFTER `persist_merged_document` has staged the doc's field
/// data in the SHARED batch txn, so a `Rejected` outcome must poison the
/// whole batch attempt (discard + per-block fallback). The rejected doc's
/// raw field data must NOT be committed (it would be queryable but
/// un-indexed), while the valid sibling in the same batch still merges.
///
/// #1128 composed with #1126: a live twin (two documents racing the same
/// value) no longer rejects — it merges via #1126's canonical pick (see
/// `remote_composite_merge_with_unique_index_twin_conflict_merges_via_canonical_pick`).
/// The poison/fallback mechanics this test guards are independent of
/// *why* a block rejects, so the violating block here is manufactured
/// via the still-live degenerate arm (a corrupted, holder-less unique
/// index entry) rather than a twin conflict.
#[test]
fn batch_merge_rejects_unique_violation_without_partial_write() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_unique_index_schema().await;
        let collection = handler
            .db()
            .find_collection_by_id(sessions_collection_id())
            .unwrap()
            .expect("sessions collection should exist");

        corrupt_unique_index_entry(&handler, &collection, "ghost-session").await;

        // Batch: [valid sibling, violating block targeting the corrupted entry].
        let (block_valid, valid_id) =
            build_session_merge_block(&blockstore, "Carol", "other-session").await;
        let (block_violating, violating_id) =
            build_session_merge_block(&blockstore, "Bob", "ghost-session").await;

        let results = handler
            .handle_block_batch(&[block_valid, block_violating])
            .await;
        assert!(
            matches!(results[0], Ok(MergeOutcome::Merged)),
            "valid sibling block must merge, got {:?}",
            results[0]
        );
        assert!(
            matches!(results[1], Ok(MergeOutcome::Rejected { .. })),
            "unique-violating batch block must classify as Rejected, got {:?}",
            results[1]
        );

        // No partial write: the rejected doc's field data must not be readable.
        assert!(
            read_session_doc(&handler, &collection, &violating_id)
                .await
                .is_none(),
            "rejected doc's field data must NOT survive the batch txn"
        );
        assert!(
            read_session_doc(&handler, &collection, &valid_id)
                .await
                .is_some(),
            "valid sibling must be committed"
        );
    })
    .unwrap()
}

/// Ordering contrast for the poison-then-fallback flow: the violating
/// block comes FIRST, so the batch attempt is poisoned before the valid
/// sibling is processed. The fallback must still merge the sibling and
/// keep result order aligned with the input blocks.
///
/// #1128 composed with #1126: as above, the violating block is
/// manufactured via the still-live degenerate arm (corrupted,
/// holder-less unique index entry) since a live twin now merges instead
/// of rejecting.
#[test]
fn batch_merge_unique_violation_first_still_merges_valid_sibling() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_unique_index_schema().await;
        let collection = handler
            .db()
            .find_collection_by_id(sessions_collection_id())
            .unwrap()
            .expect("sessions collection should exist");

        corrupt_unique_index_entry(&handler, &collection, "ghost-session").await;

        // Batch: [violating block targeting the corrupted entry, valid sibling].
        let (block_violating, violating_id) =
            build_session_merge_block(&blockstore, "Bob", "ghost-session").await;
        let (block_valid, valid_id) =
            build_session_merge_block(&blockstore, "Carol", "other-session").await;

        let results = handler
            .handle_block_batch(&[block_violating, block_valid])
            .await;
        assert!(
            matches!(results[0], Ok(MergeOutcome::Rejected { .. })),
            "unique-violating batch block must classify as Rejected, got {:?}",
            results[0]
        );
        assert!(
            matches!(results[1], Ok(MergeOutcome::Merged)),
            "valid sibling after a poisoning rejection must still merge, got {:?}",
            results[1]
        );

        assert!(
            read_session_doc(&handler, &collection, &violating_id)
                .await
                .is_none(),
            "rejected doc's field data must NOT survive the batch txn"
        );
        assert!(
            read_session_doc(&handler, &collection, &valid_id)
                .await
                .is_some(),
            "valid sibling must be committed"
        );
    })
    .unwrap()
}

/// Ownership recorded by an earlier block in a shared batch transaction must
/// be visible when the next composite resolves its identity. Neither block is
/// placed in the blockstore: the child can resolve only through the parent's
/// staged owner mapping, not by opening a separate read transaction and
/// walking the parent block.
#[test]
fn batch_composite_identity_observes_staged_parent_ownership() {
    workers::block_on(async {
        let (handler, _blockstore, _bus) = make_handler_with_schema_and_bus().await;

        let payload = |priority| CompositeDeltaPayload {
            collection_version_id: users_version_id().to_string(),
            priority,
            status: 1,
        };
        let genesis = Block::new(CrdtDelta::Composite(payload(1)), vec![], vec![]);
        let genesis_cid = genesis.generate_cid().unwrap();
        let doc_id = db::block::builder::derive_doc_id(&genesis_cid);
        let child = Block::new(CrdtDelta::Composite(payload(2)), vec![genesis_cid], vec![]);
        let child_cid = child.generate_cid().unwrap();

        let blocks = [
            composite_merge_block(genesis_cid, &genesis, &doc_id),
            composite_merge_block(child_cid, &child, &doc_id),
        ];
        let results = handler
            .try_batch_merge(&blocks)
            .await
            .expect("child identity must observe the genesis owner staged by the same batch");

        assert_eq!(results.len(), 2);
        assert!(
            results
                .iter()
                .all(|result| matches!(result, Ok(MergeOutcome::Merged))),
            "both staged parent and child must merge: {results:?}"
        );
    })
    .unwrap()
}

/// A batch ancestry replay resolves the root identity once and carries it
/// through every explicit merge frame. Counting blockstore reads makes the
/// complexity regression deterministic: resolving every ancestor afresh costs
/// O(N^2), while one identity walk plus one merge walk is O(N).
#[test]
fn batch_composite_identity_walk_is_linear_in_ancestry_depth() {
    workers::block_on(async {
        let (handler, inner_blockstore, counting_blockstore) =
            make_counting_handler_with_schema().await;

        const DEPTH: usize = 64;
        let mut parent_cid = None;
        let mut genesis_cid = None;
        let mut tip = None;

        for priority in 1..=DEPTH as u64 {
            let block = Block::new(
                CrdtDelta::Composite(CompositeDeltaPayload {
                    collection_version_id: users_version_id().to_string(),
                    priority,
                    status: 1,
                }),
                parent_cid.into_iter().collect(),
                vec![],
            );
            let cid = block.generate_cid().unwrap();
            inner_blockstore
                .put(&cid, &block.to_dag_cbor().unwrap())
                .await
                .unwrap();
            genesis_cid.get_or_insert(cid);
            parent_cid = Some(cid);
            tip = Some((cid, block));
        }

        let (tip_cid, tip_block) = tip.expect("chain has a tip");
        let doc_id = db::block::builder::derive_doc_id(&genesis_cid.expect("chain has a genesis"));
        let results = handler
            .try_batch_merge(&[composite_merge_block(tip_cid, &tip_block, &doc_id)])
            .await
            .unwrap();
        assert!(matches!(results.as_slice(), [Ok(MergeOutcome::Merged)]));

        let get_count = counting_blockstore.get_count();
        assert!(
            get_count <= DEPTH * 3,
            "depth-{DEPTH} replay performed {get_count} block reads; expected linear work"
        );
    })
    .unwrap()
}

#[test]
fn merge_depth_policy_accepts_last_supported_depth_and_rejects_limit() {
    let (handler, _) = make_handler();
    let block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: users_version_id().to_string(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![],
    );
    let cid = block.generate_cid().unwrap();

    assert!(handler
        .ensure_merge_depth(&cid, DEFAULT_MAX_MERGE_DEPTH - 1)
        .is_ok());
    assert!(matches!(
        handler.ensure_merge_depth(&cid, DEFAULT_MAX_MERGE_DEPTH).map_err(MergeError::from),
        Err(MergeError::DepthExceeded {
            cid: error_cid,
            depth: DEFAULT_MAX_MERGE_DEPTH,
        }) if error_cid == cid
    ));

    let custom_handler = DbMergeHandler::new_with_max_merge_depth(
        handler.db().clone(),
        handler.blockstore().clone(),
        17,
    );
    assert!(custom_handler.ensure_merge_depth(&cid, 16).is_ok());
    assert!(matches!(
        custom_handler
            .ensure_merge_depth(&cid, 17)
            .map_err(MergeError::from),
        Err(MergeError::DepthExceeded { depth: 17, .. })
    ));
}

#[test]
fn composite_identity_uses_merge_depth_policy() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();
        let handler = DbMergeHandler::new_with_max_merge_depth(
            handler.db().clone(),
            handler.blockstore().clone(),
            17,
        );
        let payload = |priority| CompositeDeltaPayload {
            collection_version_id: users_version_id().to_string(),
            priority,
            status: 1,
        };
        let genesis = Block::new(CrdtDelta::Composite(payload(1)), vec![], vec![]);
        let genesis_cid = genesis.generate_cid().unwrap();
        blockstore
            .put(&genesis_cid, &genesis.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let child = Block::new(CrdtDelta::Composite(payload(2)), vec![genesis_cid], vec![]);
        let child_cid = child.generate_cid().unwrap();

        assert!(matches!(
            handler
                .resolve_composite_doc_id(&child_cid, &child, 16)
                .await.map_err(MergeError::from),
            Err(MergeError::DepthExceeded {
                cid: error_cid,
                depth: 17,
            }) if error_cid == genesis_cid
        ));
    })
    .unwrap()
}

/// Regression: resolving a composite's DocID walks its full ancestry, and
/// that ancestry is as deep as the document's update history. The recursive
/// predecessor of `resolve_composite_doc_id_inner` burned one async frame
/// per ancestor and overflowed small thread stacks (iOS FFI workers
/// crash-looped on launch merging long-lived documents). This drives the
/// resolver over a 4096-deep ownerless chain on a deliberately small
/// (512 KiB) stack: the iterative walk succeeds where recursion dies.
#[test]
fn resolve_composite_doc_id_walks_deep_ancestry_on_a_small_stack() {
    std::thread::Builder::new()
        .name("small-stack-resolver".to_string())
        .stack_size(512 * 1024)
        .spawn(|| {
            workers::block_on(async {
                let (handler, blockstore) = make_handler();

                const DEPTH: usize = 4096;
                let genesis = Block::new(
                    CrdtDelta::Composite(CompositeDeltaPayload {
                        collection_version_id: users_version_id().to_string(),
                        priority: 1,
                        status: 1,
                    }),
                    vec![],
                    vec![],
                );
                let genesis_cid = genesis.generate_cid().unwrap();
                blockstore
                    .put(&genesis_cid, &genesis.to_dag_cbor().unwrap())
                    .await
                    .unwrap();

                let mut parent_cid = genesis_cid;
                let mut tip_block = genesis;
                for priority in 2..(DEPTH as u64 + 2) {
                    let block = Block::new(
                        CrdtDelta::Composite(CompositeDeltaPayload {
                            collection_version_id: users_version_id().to_string(),
                            priority,
                            status: 1,
                        }),
                        vec![parent_cid],
                        vec![],
                    );
                    let cid = block.generate_cid().unwrap();
                    blockstore
                        .put(&cid, &block.to_dag_cbor().unwrap())
                        .await
                        .unwrap();
                    parent_cid = cid;
                    tip_block = block;
                }

                // No owner-index entries anywhere: the resolver must walk
                // the entire chain to the genesis and derive from its CID.
                let resolved = handler
                    .resolve_composite_doc_id(&parent_cid, &tip_block, 0)
                    .await
                    .expect("deep ancestry must resolve without overflowing the stack");
                assert_eq!(resolved, db::block::builder::derive_doc_id(&genesis_cid));
            })
            .unwrap();
        })
        .unwrap()
        .join()
        .expect("small-stack resolver thread must not crash");
}

/// Regression (PR #1316 review): later heads must not be probed until the
/// first head's subtree is exhausted. The tip has heads `[first, later]`
/// where `first` is a reachable genesis and `later` carries a unique owner
/// entry for a DIFFERENT document — eager sibling probing would return the
/// later head's owner; first-head-first DFS (recursive parity) must resolve
/// through `first`'s genesis.
#[test]
fn resolve_composite_doc_id_explores_first_head_before_probing_later_siblings() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();

        let make_composite = |priority: u64, heads: Vec<Cid>| {
            Block::new(
                CrdtDelta::Composite(CompositeDeltaPayload {
                    collection_version_id: users_version_id().to_string(),
                    priority,
                    status: 1,
                }),
                heads,
                vec![],
            )
        };

        let genesis_a = make_composite(1, vec![]);
        let genesis_a_cid = genesis_a.generate_cid().unwrap();
        blockstore
            .put(&genesis_a_cid, &genesis_a.to_dag_cbor().unwrap())
            .await
            .unwrap();

        // A distinct composite so its CID differs from the other genesis.
        let genesis_b = make_composite(2, vec![]);
        let genesis_b_cid = genesis_b.generate_cid().unwrap();
        blockstore
            .put(&genesis_b_cid, &genesis_b.to_dag_cbor().unwrap())
            .await
            .unwrap();

        // Block::new sorts heads lexicographically by CID string, so which
        // genesis is the FIRST head is decided by the stored order, not
        // construction order — read it back and orient the fixture on it.
        let tip = make_composite(3, vec![genesis_a_cid, genesis_b_cid]);
        let tip_cid = tip.generate_cid().unwrap();
        blockstore
            .put(&tip_cid, &tip.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let stored_heads = tip.heads.clone().expect("tip has two heads");
        let first_head_cid = stored_heads[0];
        let later_head_cid = stored_heads[1];

        // Register a unique owner for the LATER head only: the wrong answer if
        // sibling probing happens before the first subtree is explored.
        register_test_block_owner(&handler, 7, "doc-of-later-head", &later_head_cid).await;

        let resolved = handler
            .resolve_composite_doc_id(&tip_cid, &tip, 0)
            .await
            .unwrap();
        assert_eq!(
            resolved,
            db::block::builder::derive_doc_id(&first_head_cid),
            "the first head's subtree must resolve before any later sibling is probed"
        );
    })
    .unwrap()
}

#[test]
fn first_materialization_arrivals_include_peer_batches_once() {
    workers::block_on(async {
        use query::fetcher::DocumentArrivalOptions;
        let (handler, blockstore, _) = make_handler_with_schema_and_bus().await;
        let first = build_merge_block(&blockstore, "arrival-first", 30).await;
        let second = build_merge_block(&blockstore, "arrival-second", 31).await;
        let first_id = first.doc_id.clone();
        let second_id = second.doc_id.clone();
        let blocks = [first, second];
        let results = handler.handle_block_batch(&blocks).await;
        assert!(
            results
                .iter()
                .all(|v| matches!(v, Ok(MergeOutcome::Merged))),
            "{results:?}"
        );
        let results = handler.handle_block_batch(&blocks).await;
        assert!(results.iter().all(Result::is_ok), "{results:?}");
        let fetcher = db::LensedAutoCommitFetcher::new(handler.db().clone());
        let page = arrivals_page(
            &fetcher,
            &DocumentArrivalOptions {
                collection: "Users".into(),
                after: 0,
                limit: 10,
                doc_ids: None,
            },
        )
        .await;
        assert_eq!(page.head, 2);
        assert_eq!(
            page.entries
                .iter()
                .map(|v| v.doc_id.as_str())
                .collect::<Vec<_>>(),
            vec![first_id.as_str(), second_id.as_str()]
        );
    })
    .unwrap()
}

#[test]
fn peer_update_is_discovered_once_by_committed_cursor() {
    workers::block_on(async {
        let (handler, blockstore, _) = make_handler_with_schema_and_bus().await;
        let collection = handler
            .db()
            .find_collection_by_id(users_collection_id())
            .unwrap()
            .unwrap();
        let mut doc = Document::new(collection.schema_arc());
        doc.set("name", "before").unwrap();
        doc.set_collection_version_id(users_version_id());
        let (doc_id, _, created) = create_doc_locally(&handler, &collection, &mut doc).await;
        let mut changed_value = Vec::new();
        ciborium::into_writer(&NormalValue::String("after".into()), &mut changed_value).unwrap();
        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "name".into(),
                collection_version_id: users_version_id().to_string(),
                priority: 2,
                data: changed_value,
            }),
            created.field_cids,
            vec![],
        );
        let field_cid = field.generate_cid().unwrap();
        blockstore
            .put(&field_cid, &field.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let payload = CompositeDeltaPayload {
            collection_version_id: users_version_id().to_string(),
            priority: 7,
            status: 1,
        };
        let block = Block::new(
            CrdtDelta::Composite(payload.clone()),
            vec![created.cid],
            vec![DAGLink::new("name", field_cid)],
        );
        let cid = block.generate_cid().unwrap();
        blockstore
            .put(&cid, &block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let id = doc_id.to_string();
        let metadata = BlockMetadata::normal(
            &id,
            users_collection_id(),
            "did:key:z6MkrBatchMergeTest",
            None,
            false,
        );
        handler
            .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
            .await
            .unwrap();
        handler
            .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
            .await
            .unwrap();
        let page = super::update_journal::journal(handler.db()).await;
        assert_eq!(page.head, 1);
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].doc_id, id);
        assert_eq!(page.entries[0].cid, cid.to_string());
    })
    .unwrap();
}

#[test]
fn first_materialization_and_local_create_arrive_in_commit_order() {
    workers::block_on(async {
        use query::fetcher::DocumentArrivalOptions;
        use query::DocMutator;
        let (handler, blockstore, _) = make_handler_with_schema_and_bus().await;
        let local = db::DbDocMutator::new(
            handler.db().clone(),
            handler.db().new_txn(false).await.unwrap(),
        );
        let mut document = document::Document::new(users_collection());
        document.set("name", "local").unwrap();
        let local_id = local
            .create("Users", document)
            .await
            .unwrap()
            .doc_id
            .to_string();
        let peer = build_merge_block(&blockstore, "peer", 30).await;
        let peer_id = peer.doc_id.clone();
        let results = handler.handle_block_batch(&[peer]).await;
        assert!(
            results
                .iter()
                .all(|result| matches!(result, Ok(MergeOutcome::Merged))),
            "{results:?}"
        );
        local.take_txn().await.unwrap().commit().await.unwrap();
        let fetcher = db::LensedAutoCommitFetcher::new(handler.db().clone());
        let page = arrivals_page(
            &fetcher,
            &DocumentArrivalOptions {
                collection: "Users".into(),
                after: 0,
                limit: 10,
                doc_ids: None,
            },
        )
        .await;
        assert_eq!(page.head, 2);
        assert_eq!(page.entries[0].doc_id, peer_id);
        assert_eq!(page.entries[1].doc_id, local_id);
    })
    .unwrap()
}

/// A register and a document from an older peer both hold the array [1].
/// A concurrent Blob [2] must win in both places.
#[test]
fn legacy_blob_part_agrees_with_register() {
    check_legacy_blob(&[0x81, 1], &[0x81, 1], &[0x41, 2]);
}

#[test]
fn unprojectable_document_part_does_not_block_a_resolved_put() {
    check_legacy_blob(&[0x81, 0x19, 1, 0x2c], &[0x41, 1], &[0x41, 2]);
}

#[test]
fn a_blob_wins_a_tie_against_a_register_that_never_was_one() {
    let legacy = &[0x81, 0x19, 1, 0x2c];
    check_legacy_blob(legacy, legacy, &[0x41, 2]);
}

fn check_legacy_blob(document_bytes: &[u8], register_bytes: &[u8], expected: &[u8]) {
    merge_legacy_blob(document_bytes, register_bytes, 2, &[0x41, 2], expected);
}

#[test]
fn a_replicated_immutable_float32_accepts_the_same_rounded_integer() {
    let mut stored = Vec::new();
    ciborium::into_writer(&16_777_216.0_f32, &mut stored).unwrap();
    let mut wire = Vec::new();
    ciborium::into_writer(&16_777_217_i64, &mut wire).unwrap();
    let rounded = NormalValue::Float32(16_777_216.0);
    merge_legacy_value(
        (
            "type Files { content: Float32 @immutable }",
            rounded.clone(),
        ),
        &stored,
        &stored,
        2,
        &wire,
        Some((&stored, rounded)),
    );
}

#[test]
fn a_replicated_immutable_datetime_accepts_the_same_timestamp() {
    let text = "2024-01-01T00:00:00.5Z";
    let time = NormalValue::Time(document::parse_rfc3339("2024-01-01T00:00:00.500+00:00").unwrap());
    let mut stored = Vec::new();
    ciborium::into_writer(text, &mut stored).unwrap();
    let mut wire = Vec::new();
    ciborium::into_writer(&time, &mut wire).unwrap();
    merge_legacy_value(
        ("type Files { content: DateTime @immutable }", time),
        &stored,
        &stored,
        2,
        &wire,
        Some((&stored, NormalValue::String(text.into()))),
    );
}

#[test]
fn immutable_datetime_rejects_changed_or_invalid_replay() {
    let original = "2024-01-01T00:00:00.5Z";
    for (prior, incoming) in [
        (original, "2024-01-01T00:00:00.6Z"),
        (original, "2024-01-01T01:00:00.5+01:00"),
        ("invalid", "invalid"),
    ] {
        let mut stored = Vec::new();
        ciborium::into_writer(prior, &mut stored).unwrap();
        let mut wire = Vec::new();
        ciborium::into_writer(incoming, &mut wire).unwrap();
        merge_legacy_value(
            (
                "type Files { content: DateTime @immutable }",
                NormalValue::Time(document::parse_rfc3339(original).unwrap()),
            ),
            &stored,
            &stored,
            2,
            &wire,
            None,
        );
    }
}

#[test]
fn a_replicated_immutable_float64_accepts_the_same_integer() {
    let stored = &[0xf9, 0x47, 0];
    merge_legacy_value(
        (
            "type Files { content: Float64 @immutable }",
            NormalValue::Float64(7.0),
        ),
        stored,
        stored,
        2,
        &[7],
        Some((stored, NormalValue::Float64(7.0))),
    );
}

#[test]
fn a_legacy_integer_seed_is_projected_before_the_float_tie_break() {
    // The old part (07) sorts below the incoming 6.0 (f9 4600). Its
    // projected 7.0 (f9 4700) must beat 6.0 before any later repair.
    merge_legacy_value(
        ("type Files { content: Float64 }", NormalValue::Null),
        &[7],
        &[0xf6],
        1,
        &[0xf9, 0x46, 0],
        Some((&[0xf9, 0x47, 0], NormalValue::Float64(7.0))),
    );
}

#[test]
fn an_unprojectable_document_at_the_head_priority_seeds_the_register() {
    // The document used a wide integer. The register seed is the
    // materialized value encoded by LwwField::stored, not a copy of those bytes.
    let wide = &[0x81, 0x1a, 0, 0, 1, 0x2c];
    let smaller = &[0x81, 0x19, 1, 0];
    merge_legacy_value(
        ("type Files { content: Blob }", NormalValue::Null),
        wide,
        &[0xf6],
        1,
        smaller,
        Some((&[0x81, 0x19, 1, 0x2c], NormalValue::IntArray(vec![300]))),
    );
}

#[test]
fn an_in_flight_legacy_block_uses_the_document_seeds_spelling() {
    let wide = &[0x81, 0x1a, 0, 0, 1, 0x2c];
    merge_legacy_blob(&[0x41, 1], &[0x41, 1], 2, wide, &[0x41, 1]);
    let larger = &[0x81, 0x19, 2, 0];
    merge_legacy_blob(wide, wide, 2, larger, larger);
    merge_legacy_blob(wide, wide, 2, &[0x41, 2], &[0x41, 2]);
    merge_legacy_blob(wide, &[0x41, 1], 1, larger, &[0x41, 1]);
}

#[test]
fn legacy_bytes_remain_bytes_for_blocks_registers_and_document_seeds() {
    let bytes = &[0x42, 1, 2][..];
    let empty = &[0xf6][..];
    for sdl in [
        "type Files { content: String }",
        "type Files { content: [Int] }",
    ] {
        merge_legacy_value(
            (sdl, NormalValue::Null),
            bytes,
            empty,
            1,
            empty,
            Some((bytes, NormalValue::Bytes(vec![1, 2]))),
        );
    }
    for (doc, register, priority, incoming) in [
        (empty, empty, 2, bytes),
        (bytes, bytes, 2, empty),
        (bytes, empty, 1, empty),
    ] {
        merge_legacy_value(
            ("type Files { content: Float64 }", NormalValue::Null),
            doc,
            register,
            priority,
            incoming,
            Some((bytes, NormalValue::Bytes(vec![1, 2]))),
        );
    }
}

#[test]
fn a_relation_document_seed_recovers_an_old_wire_register() {
    let schema = schema::CollectionBuilder::new("Target", "bafytarget")
        .field(schema::FieldDescription::new(
            "1",
            "name",
            schema::FieldKind::string(),
            schema::CType::LwwRegister,
        ))
        .build();
    let mut child = Document::new(schema);
    child.set("name", "Ann").unwrap();
    child.set_id(document::DocID::new_v0_from_seed("target"));
    let child = NormalValue::Document(Box::new(child));
    let mut wire = Vec::new();
    ciborium::into_writer(&child, &mut wire).unwrap();
    let map = b"\xa1\x64name\x63Ann";
    let sdl = "type Files { content: Target } type Target { name: String files: [Files] }";
    let envelope = NormalValue::Json(
        serde_json::json!({"values":{"z":{"crdt_type":{"custom":"label"},"value":"x"}}}),
    );
    let stored = crdt::field::LwwField::stored("content".into(), 1, &envelope).unwrap();
    merge_legacy_value(
        (sdl, child.clone()),
        &stored.value,
        &[0xf6],
        1,
        &[0xf6],
        Some((&stored.value, envelope)),
    );
    // A materialized relation is a child map. Reseeding must neither
    // collapse its integer to a float nor unwrap a real `values` field.
    for map in [
        // Both keys outrank the replayed genesis key `name`.
        serde_json::json!({"number": 9_007_199_254_740_993_i64}),
        serde_json::json!({"values": {}}),
    ] {
        let mut raw = Vec::new();
        ciborium::into_writer(&map, &mut raw).unwrap();
        merge_legacy_value(
            (sdl, child.clone()),
            &raw,
            &[0x80],
            1,
            &[0x80],
            Some((&raw, NormalValue::Json(map))),
        );
    }
    // Neither the stored part nor its accidental wire projection may
    // override the register's already resolved equal-priority winner.
    let winner = b"\xa1\x61a\x61x";
    merge_legacy_value(
        (sdl, child.clone()),
        &stored.value,
        winner,
        2,
        &[0xf6],
        Some((winner, NormalValue::Json(serde_json::json!({"a":"x"})))),
    );
    merge_legacy_value(
        (sdl, child),
        map,
        &wire,
        1,
        &[0xf6],
        Some((map, NormalValue::Json(serde_json::json!({"name":"Ann"})))),
    );
}

#[test]
fn json_document_seeds_keep_exact_integers() {
    use serde_json::json;

    let big = 9_007_199_254_740_993_i64;
    for value in [
        NormalValue::Json(json!({"n": big})),
        NormalValue::JsonArray(vec![json!(null), json!({"nested": [-big]})]),
    ] {
        let mut bytes = Vec::new();
        ciborium::into_writer(&value, &mut bytes).unwrap();
        // The register and incoming block both hold []. At equal priority
        // the local container outranks them, so repair must persist its vote.
        merge_legacy_value(
            ("type Files { content: JSON }", value.clone()),
            &bytes,
            &[0x80],
            1,
            &[0x80],
            Some((&bytes, value)),
        );
    }
}

#[test]
fn a_nonfinite_json_array_cannot_win_as_a_legacy_float_array() {
    merge_legacy_value(
        ("type Files { content: JSON }", NormalValue::Bool(true)),
        &[0xf5],
        &[0xf5],
        1,
        &[0x81, 0xf9, 0x7e, 0],
        None,
    );
}

#[test]
fn trailing_data_in_a_legacy_block_is_terminal() {
    merge_legacy_value(
        (
            "type Files { content: [Int!] }",
            NormalValue::IntArray(vec![0]),
        ),
        &[0x81, 0],
        &[0x81, 0],
        2,
        &[0x82, 0xf6, 1, 1],
        None,
    );
}

/// The state a Blob of `bytes` has now, and its value.
fn blob_state(bytes: &[u8]) -> (Vec<u8>, NormalValue) {
    let value = NormalValue::Blob(defra_core::BlobValue::inline(bytes.to_vec()));
    let state = crdt::field::LwwField::stored("content".into(), 0, &value).unwrap();
    (state.value, value)
}

/// `expected` is a Blob when it is a CBOR byte string of one byte.
fn merge_legacy_blob(
    document_bytes: &[u8],
    register_bytes: &[u8],
    priority: u8,
    incoming: &[u8],
    expected: &[u8],
) {
    let (expected, expected_value) = match expected {
        [0x41, byte] => blob_state(&[*byte]),
        [0x81, 0x19, 2, 0] => (expected.to_vec(), NormalValue::IntArray(vec![512])),
        _ => (expected.to_vec(), NormalValue::IntArray(vec![300])),
    };
    merge_legacy_value(
        ("type Files { content: Blob }", NormalValue::Bytes(vec![0])),
        document_bytes,
        register_bytes,
        priority,
        incoming,
        Some((&expected, expected_value)),
    );
}

#[test]
fn a_legacy_non_null_int_array_with_a_null_element_still_replays() {
    let legacy = &[0x82, 0xf6, 1];
    merge_legacy_value(
        (
            "type Files { content: [Int!] }",
            NormalValue::IntArray(vec![0]),
        ),
        &[0x81, 0],
        &[0x81, 0],
        2,
        legacy,
        Some((
            &[0x82, 0xf6, 0xf9, 0x3c, 0],
            NormalValue::JsonArray(vec![serde_json::Value::Null, serde_json::json!(1)]),
        )),
    );
}

#[test]
#[mantra_macros::req_test("defra.events.delivery.merge-once")]
fn a_losing_branch_journals_only_a_visible_legacy_repair() {
    let text = |time: &str| {
        let value = NormalValue::String(time.into());
        crdt::field::LwwField::stored("content".into(), 0, &value)
            .unwrap()
            .value
    };
    let (old, now) = ("2024-01-01T00:00:00+00:00", "2024-01-01T00:00:00Z");
    // Both registers need repair, but only the first document still reads as the
    // older spelling. The older peer's bytes must never replace either.
    for parent_seen in [false, true] {
        for (document, journaled) in [(old, true), (now, false)] {
            merge_legacy_value_at(
                (
                    "type Files { content: DateTime }",
                    NormalValue::Time(document::parse_rfc3339("2020-01-01T00:00:00Z").unwrap()),
                ),
                &text(document),
                &text(old),
                3,
                (2, &text("2021-01-01T00:00:00Z")),
                Some((&text(now), NormalValue::String(now.into()))),
                Some((parent_seen, journaled)),
            );
        }
    }

    // Every older form of a Blob already reads as the Blob, so none is an update.
    let array = &[0x82, 1, 2][..];
    let blob = &[0x42, 1, 2][..];
    let (state, value) = blob_state(&[1, 2]);
    for parent_seen in [false, true] {
        for (document, journaled) in [(array, false), (blob, false)] {
            merge_legacy_value_at(
                ("type Files { content: Blob }", NormalValue::Bytes(vec![0])),
                document,
                array,
                3,
                (2, &[0x41, 9]),
                Some((&state, value.clone())),
                Some((parent_seen, journaled)),
            );
        }
    }
}

fn merge_legacy_value(
    schema: (&str, NormalValue),
    document_bytes: &[u8],
    register_bytes: &[u8],
    priority: u8,
    incoming: &[u8],
    expected: Option<(&[u8], NormalValue)>,
) {
    merge_legacy_value_at(
        schema,
        document_bytes,
        register_bytes,
        priority,
        (priority, incoming),
        expected,
        None,
    );
}

fn merge_legacy_value_at(
    schema: (&str, NormalValue),
    document_bytes: &[u8],
    register_bytes: &[u8],
    priority: u8,
    (incoming_priority, incoming): (u8, &[u8]),
    expected: Option<(&[u8], NormalValue)>,
    journal: Option<(bool, bool)>,
) {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();
        handler
            .db()
            .add_collection(&defra_core::RequestContext::ambient(), schema.0)
            .await
            .unwrap();
        let mut collection = handler.db().get_collection("Files").unwrap().unwrap();
        if matches!(&schema.1, NormalValue::Document(_)) {
            // SDL relations use a separate ID field and no block writer on
            // the relation itself. Exercise a stored LWW relation explicitly.
            let mut definition = collection.schema().clone();
            let field = definition
                .fields
                .iter_mut()
                .find(|f| f.name == "content")
                .unwrap();
            assert!(field.kind.is_relation());
            field.crdt_type = schema::CType::LwwRegister;
            let txn = handler.db().new_txn(false).await.unwrap();
            txn.systemstore()
                .unwrap()
                .set(
                    &storage::keys::systemstore::CollectionKey::new(&definition.version_id).bytes(),
                    &serde_json::to_vec(&definition).unwrap(),
                )
                .await
                .unwrap();
            txn.commit().await.unwrap();
            let _ = handler
                .db()
                .add_collection_to_cache(definition)
                .await
                .unwrap();
            collection = handler.db().get_collection("Files").unwrap().unwrap();
        }
        let version = collection.version_id();
        let mut doc = Document::new(collection.schema_arc());
        doc.set("content", schema.1).unwrap();
        doc.set_collection_version_id(version);
        let (doc_id, short_id, created) = create_doc_locally(&handler, &collection, &mut doc).await;
        let id = doc_id.to_string();
        let metadata = BlockMetadata::normal(
            &id,
            collection.collection_id(),
            "did:key:z6MkrBlob",
            None,
            false,
        );
        if matches!(journal, Some((true, _))) {
            // Mark the parent seen through a real merge before installing
            // the legacy state. Only the arriving branch can repair it now.
            let genesis = Block::from_dag_cbor(&created.block).unwrap();
            let CrdtDelta::Composite(payload) = &genesis.delta else {
                panic!("expected composite")
            };
            handler
                .process_composite_delta(&created.cid, &genesis, payload, &metadata, false, 0)
                .await
                .unwrap();
        }
        let register = storage::keys::CRDTValueKey::new(
            version.to_string(),
            id.as_bytes().to_vec(),
            "content",
        );
        let key = collection.doc_key(short_id);
        let txn = handler.db().new_txn(false).await.unwrap();
        {
            let datastore = txn.datastore().unwrap();
            let bytes = datastore.get(&key).await.unwrap().unwrap();
            let mut stored = crdt::stored::StoredDocument::decode(&bytes).unwrap();
            let part = stored
                .fields
                .values_mut()
                .find(|field| field.name == "content")
                .unwrap();
            part.priority = u64::from(priority);
            part.value = document_bytes.to_vec();
            datastore
                .set(&register.bytes(), register_bytes)
                .await
                .unwrap();
            datastore
                .set(&register.priority_key().bytes(), &[priority])
                .await
                .unwrap();
            datastore
                .set(&key, &stored.encode().unwrap())
                .await
                .unwrap();
        }
        txn.force_commit().await.unwrap();

        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "content".into(),
                collection_version_id: version.to_string(),
                priority: u64::from(incoming_priority),
                data: incoming.to_vec(),
            }),
            created.field_cids,
            vec![],
        );
        let field_cid = field.generate_cid().unwrap();
        blockstore
            .put(&field_cid, &field.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let payload = CompositeDeltaPayload {
            collection_version_id: version.to_string(),
            priority: 2,
            status: 1,
        };
        let block = Block::new(
            CrdtDelta::Composite(payload.clone()),
            vec![created.cid],
            vec![DAGLink::new("content", field_cid)],
        );
        let cid = block.generate_cid().unwrap();
        blockstore
            .put(&cid, &block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let result = handler
            .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
            .await;
        let Some((expected, expected_value)) = expected else {
            if collection
                .schema()
                .field_by_name("content")
                .unwrap()
                .immutable
            {
                assert_eq!(
                    result.unwrap(),
                    MergeOutcome::Skipped {
                        reason: "immutable field 'content' cannot be changed".into(),
                        terminal: true,
                    }
                );
                return;
            }
            let error = MergeError::from(result.unwrap_err());
            assert!(matches!(error, MergeError::BlockDecode(_)), "{error}");
            assert_eq!(
                handler.error_disposition(&error),
                MergeErrorDisposition::Terminal
            );
            return;
        };
        assert_eq!(result.unwrap(), MergeOutcome::Merged);
        if let Some((parent_seen, journaled)) = journal {
            let page = super::update_journal::journal_for(handler.db(), "Files").await;
            assert_eq!(page.head, u64::from(journaled));
            if journaled {
                assert_eq!(page.entries.len(), 1);
                assert_eq!(page.entries[0].doc_id, id);
                let repairing_block = if parent_seen { cid } else { created.cid };
                assert_eq!(page.entries[0].cid, repairing_block.to_string());
            }
        }

        let txn = handler.db().new_txn(true).await.unwrap();
        let datastore = txn.datastore().unwrap();
        let winner = datastore.get(&register.bytes()).await.unwrap().unwrap();
        assert_eq!(
            winner.as_ref(),
            expected,
            "doc={document_bytes:?} register={register_bytes:?} incoming={incoming:?}"
        );
        let bytes = datastore.get(&key).await.unwrap().unwrap();
        let stored = crdt::stored::StoredDocument::decode(&bytes).unwrap();
        let part = stored
            .fields
            .values()
            .find(|field| field.name == "content")
            .unwrap();
        assert_eq!(part.priority, u64::from(priority));
        assert_eq!(part.value.as_slice(), winner.as_ref());
        let doc = stored
            .materialize(collection.schema_arc(), collection.crdts())
            .unwrap();
        assert_eq!(doc.get("content"), Some(&expected_value));
    })
    .unwrap()
}

#[test]
fn remote_field_tombstone_clears_materialized_value_and_keeps_its_priority() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler_with_immutable_schema().await;
        let collection = handler
            .db()
            .find_collection_by_id(agentdocs_collection_id())
            .unwrap()
            .unwrap();
        let mut doc = Document::from_json_str(
            r#"{"agent_did":"did:key:alice","body":"before"}"#,
            collection.schema_arc(),
        )
        .unwrap();
        doc.set_collection_version_id(agentdocs_version_id());
        let (doc_id, short_id, created) = create_doc_locally(&handler, &collection, &mut doc).await;
        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "body".into(),
                collection_version_id: agentdocs_version_id().to_string(),
                priority: 2,
                data: Vec::new(),
            }),
            created.field_cids,
            vec![],
        );
        let field_cid = field.generate_cid().unwrap();
        blockstore
            .put(&field_cid, &field.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let payload = CompositeDeltaPayload {
            collection_version_id: agentdocs_version_id().to_string(),
            priority: 7,
            status: 1,
        };
        let block = Block::new(
            CrdtDelta::Composite(payload.clone()),
            vec![created.cid],
            vec![DAGLink::new("body", field_cid)],
        );
        let cid = block.generate_cid().unwrap();
        blockstore
            .put(&cid, &block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let id = doc_id.to_string();
        let result = handler
            .process_composite_delta(
                &cid,
                &block,
                &payload,
                &BlockMetadata::normal(
                    &id,
                    agentdocs_collection_id(),
                    "did:key:z6MkrClr",
                    None,
                    false,
                ),
                false,
                0,
            )
            .await
            .unwrap();
        assert_eq!(result, MergeOutcome::Merged);
        let txn = handler.db().new_txn(true).await.unwrap();
        let bytes = txn
            .datastore()
            .unwrap()
            .get(&collection.doc_key(short_id))
            .await
            .unwrap()
            .unwrap();
        let stored = crdt::stored::StoredDocument::decode(&bytes).unwrap();
        let body = stored
            .fields
            .values()
            .find(|field| field.name == "body")
            .unwrap();
        let set = db::block::heads::document::load(&txn.headstore().unwrap(), short_id)
            .await
            .unwrap();
        let field_name = db::block::heads::document::name("body", &field_cid);
        let priority = set
            .live()
            .find(|(name, _)| *name == field_name.as_slice())
            .map(|(_, priority)| priority)
            .unwrap();
        assert_eq!(
            priority, 2,
            "field heads retain their own priority, independent of the composite"
        );
        assert_eq!(body.priority, 2);
        assert!(body.value.is_empty());
        assert!(stored
            .materialize(collection.schema_arc(), collection.crdts())
            .unwrap()
            .get("body")
            .is_none());
    })
    .unwrap()
}

#[test]
fn standalone_remote_merge_invalidates_stable_scope_after_schema_patch() {
    workers::block_on(assert_remote_merge_invalidates_stable_scope_after_schema_patch(false))
        .unwrap();
}

#[test]
fn batch_remote_merge_invalidates_stable_scope_after_schema_patch() {
    workers::block_on(assert_remote_merge_invalidates_stable_scope_after_schema_patch(true))
        .unwrap();
}

async fn assert_remote_merge_invalidates_stable_scope_after_schema_patch(batch: bool) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let bus = Arc::new(ChannelBus::new());
    let mut db = DB::from_arc(store.clone()).unwrap();
    db.set_event_bus(bus.clone());
    let db = Arc::new(db);
    db.add_collection(
        &defra_core::RequestContext::ambient(),
        "type ObservationProbe { value: String }",
    )
    .await
    .unwrap();
    let original = db.get_collection("ObservationProbe").unwrap().unwrap();
    let root_id = original.collection_id().to_owned();
    let mut scoped = bus.subscribe_collection_changes(vec![root_id.clone()]);
    db.patch_collection(
        &defra_core::RequestContext::default(),
        r#"[{"op":"add","path":"/ObservationProbe/Fields/-","value":{"Name":"extra","Kind":"String"}}]"#,
        None,
    )
    .await
    .unwrap();
    let patched = db
        .get_collection("ObservationProbe")
        .unwrap()
        .unwrap()
        .schema_arc();
    assert_eq!(patched.collection_id, root_id);
    assert_ne!(
        patched.version_id, root_id,
        "the regression requires schema-version divergence"
    );
    let mut raw = bus.subscribe(&[EventName::Update]);
    let blockstore = Arc::new(DefraBlockstore::new(store, false));
    let mut doc = Document::new(patched.clone());
    doc.set("value", NormalValue::String("remote".into()))
        .unwrap();
    let built = db::block::builder::build_blocks_from_document(
        &storage::Crdts::default(),
        &doc,
        &patched,
        &blockstore,
    )
    .await
    .unwrap();
    let handler = DbMergeHandler::new(db, blockstore);
    if batch {
        let blocks = [MergeBlock {
            cid: built.cid,
            block_data: built.block.clone(),
            doc_id: built.doc_id.clone(),
            collection_id: root_id.clone(),
            creator: "did:key:z6MkrBatchMergeTest".into(),
            sender_peer: Some("remote".into()),
            is_explicit_replicator: false,
            explicit_replay_authorization: None,
            verified_creator: None,
        }];
        let outcomes = handler.handle_block_batch(&blocks).await;
        assert!(
            matches!(outcomes.as_slice(), [Ok(MergeOutcome::Merged)]),
            "{outcomes:?}"
        );
    } else {
        let metadata = BlockMetadata::normal(
            &built.doc_id,
            &root_id,
            "did:key:z6MkrBatchMergeTest",
            Some("remote"),
            false,
        );
        assert_eq!(
            handler
                .handle_block(&built.cid, &built.block, metadata)
                .await
                .unwrap(),
            MergeOutcome::Merged
        );
    }
    let message = timeout(Duration::from_secs(1), raw.recv())
        .await
        .unwrap()
        .unwrap();
    let event = message.as_update().unwrap();
    assert_eq!(
        event.collection_id, patched.version_id,
        "raw event retains the block's schema version"
    );
    assert_eq!(event.doc_id, built.doc_id);
    assert_eq!(event.cid, built.cid);
    assert_eq!(event.block, built.block);
    let batch = timeout(Duration::from_secs(1), scoped.recv())
        .await
        .expect("a remote merge must wake the pre-patch stable collection scope")
        .unwrap();
    assert_eq!(batch.changes.len(), 1);
    assert_eq!(batch.changes[0].collection_id, root_id);
    assert_eq!(batch.changes[0].doc_id, built.doc_id);
    assert!(!batch.changes[0].has_local_write);
    assert!(!batch.resync_required);
}

fn set_peer_operation(kind: &str, add: Vec<ciborium::Value>) -> Vec<u8> {
    set_peer_edits(kind, add, Vec::new())
}

fn set_peer_edits(kind: &str, add: Vec<ciborium::Value>, remove: Vec<ciborium::Value>) -> Vec<u8> {
    let mut bytes = Vec::new();
    ciborium::into_writer(
        &ciborium::Value::Map(vec![
            (
                ciborium::Value::Text("kind".into()),
                ciborium::Value::Text(kind.into()),
            ),
            (
                ciborium::Value::Text("add".into()),
                ciborium::Value::Array(add),
            ),
            (
                ciborium::Value::Text("remove".into()),
                ciborium::Value::Array(remove),
            ),
            (
                ciborium::Value::Text("nonce".into()),
                ciborium::Value::Integer(0.into()),
            ),
        ]),
        &mut bytes,
    )
    .unwrap();
    bytes
}

async fn prepare_set_items(handler: &DbMergeHandler) -> (Collection, String, u64, Cid) {
    handler
        .db()
        .add_collection(
            &defra_core::RequestContext::ambient(),
            "type Items { floats: [Float64!] @crdt(type: set) }",
        )
        .await
        .unwrap();
    let collection = handler.db().get_collection("Items").unwrap().unwrap();
    let version = collection.version_id().to_string();
    let mut doc = Document::new(collection.schema_arc());
    doc.set("floats", NormalValue::Float64Array(vec![1.0]))
        .unwrap();
    doc.set_collection_version_id(version);
    let (doc_id, short_id, created) = create_doc_locally(handler, &collection, &mut doc).await;
    (collection, doc_id.to_string(), short_id, created.cid)
}

async fn add_set_peer(
    blockstore: &Arc<DefraBlockstore>,
    collection_version_id: String,
    parent: Cid,
    priority: u64,
    data: Vec<u8>,
) -> (Cid, Block, CompositeDeltaPayload) {
    let field = Block::new(
        CrdtDelta::Set(SetDeltaPayload {
            field_name: "floats".into(),
            priority,
            collection_version_id: collection_version_id.clone(),
            data,
        }),
        vec![parent],
        vec![],
    );
    let field_cid = field.generate_cid().unwrap();
    blockstore
        .put(&field_cid, &field.to_dag_cbor().unwrap())
        .await
        .unwrap();
    let payload = CompositeDeltaPayload {
        collection_version_id,
        priority,
        status: 1,
    };
    let composite = Block::new(
        CrdtDelta::Composite(payload.clone()),
        vec![parent],
        vec![DAGLink::new("floats", field_cid)],
    );
    let cid = composite.generate_cid().unwrap();
    let bytes = composite.to_dag_cbor().unwrap();
    blockstore.put(&cid, &bytes).await.unwrap();
    (cid, composite, payload)
}

/// A peer's set block with malformed bytes, an invalid element, or a kind
/// mismatch against the held schema version fails the same way on every
/// replay, so its merge error is terminal.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn invalid_peer_set_operation_is_terminal_while_state_mismatch_is_retryable() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();
        let (collection, doc_id_string, short_id, created_cid) =
            prepare_set_items(&handler).await;
        let version = collection.version_id().to_string();
        let metadata = BlockMetadata::normal(
            &doc_id_string,
            collection.collection_id(),
            "did:key:z6MkrSetMerge",
            Some("peer"),
            false,
        );

        for data in [
            vec![0xff],
            set_peer_operation(
                "Float64",
                vec![ciborium::Value::Map(vec![(
                    ciborium::Value::Text("Float64".into()),
                    ciborium::Value::Float(f64::NAN),
                )])],
            ),
            set_peer_operation(
                "Int",
                vec![ciborium::Value::Map(vec![(
                    ciborium::Value::Text("Int".into()),
                    ciborium::Value::Integer(1.into()),
                )])],
            ),
        ] {
            let (cid, block, payload) =
                add_set_peer(&blockstore, version.clone(), created_cid, 2, data).await;
            let error = MergeError::from(
                handler
                    .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
                    .await
                    .unwrap_err(),
            );
            assert!(matches!(error, MergeError::BlockDecode(_)), "{error}");
            assert_eq!(
                handler.error_disposition(&error),
                MergeErrorDisposition::Terminal
            );
        }

        let mut stored_state = Vec::new();
        ciborium::into_writer(
            &serde_json::json!({
                "kind": "String",
                "ops": [vec![0u8; 32]],
                "winners": [{
                    "priority": 1,
                    "op": 0,
                    "present": false,
                    "element": {"String": "a"},
                }],
            }),
            &mut stored_state,
        )
        .unwrap();
        let txn = handler.db().new_txn(false).await.unwrap();
        {
            let datastore = txn.datastore().unwrap();
            let key = collection.doc_key(short_id);
            let bytes = datastore.get(&key).await.unwrap().unwrap();
            let mut stored = crdt::stored::StoredDocument::decode(&bytes).unwrap();
            let part = stored
                .fields
                .values_mut()
                .find(|field| field.name == "floats")
                .unwrap();
            part.value = stored_state;
            datastore
                .set(&key, &stored.encode().unwrap())
                .await
                .unwrap();
        }
        txn.force_commit().await.unwrap();

        let finite = ciborium::Value::Map(vec![(
            ciborium::Value::Text("Float64".into()),
            ciborium::Value::Float(1.0),
        )]);
        let (cid, block, payload) = add_set_peer(
            &blockstore,
            version,
            created_cid,
            3,
            set_peer_operation("Float64", vec![finite]),
        )
        .await;
        let error = MergeError::from(
            handler
                .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
                .await
                .unwrap_err(),
        );
        assert!(
            matches!(&error, MergeError::MergeFailed(message) if message.contains("floats set element type changed")),
            "{error}"
        );
        assert_eq!(
            handler.error_disposition(&error),
            MergeErrorDisposition::Retryable
        );
    })
    .unwrap();
}

/// A set operation from a schema version this node does not hold yet is a
/// declaration conflict, not an invalid block, so its merge stays retryable.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_operation_from_an_unloaded_schema_version_stays_retryable() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();
        let (collection, doc_id_string, _short_id, created_cid) =
            prepare_set_items(&handler).await;
        let metadata = BlockMetadata::normal(
            &doc_id_string,
            collection.collection_id(),
            "did:key:z6MkrSetMerge",
            Some("peer"),
            false,
        );
        let element = ciborium::Value::Map(vec![(
            ciborium::Value::Text("Int".into()),
            ciborium::Value::Integer(1.into()),
        )]);
        let (cid, block, payload) = add_set_peer(
            &blockstore,
            "unknown-schema-version".into(),
            created_cid,
            2,
            set_peer_operation("Int", vec![element]),
        )
        .await;
        let error = MergeError::from(
            handler
                .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
                .await
                .unwrap_err(),
        );
        assert!(
            matches!(&error, MergeError::MergeFailed(message) if message.contains("floats set elements have the wrong type")),
            "{error}"
        );
        assert_eq!(
            handler.error_disposition(&error),
            MergeErrorDisposition::Retryable
        );
    })
    .unwrap();
}

/// A wrong-kind set operation naming a schema version this node still holds,
/// even though that version is no longer active, is terminal.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_wrong_kind_set_operation_for_a_held_inactive_version_is_terminal() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();
        let (old_collection, doc_id_string, _short_id, created_cid) =
            prepare_set_items(&handler).await;
        let old_version = old_collection.version_id().to_string();
        handler
            .db()
            .patch_collection(
                &defra_core::RequestContext::ambient(),
                r#"[{"op":"add","path":"/Items/Fields/-","value":{"Name":"extra","Kind":"Int"}}]"#,
                None,
            )
            .await
            .unwrap();
        let active = handler.db().get_collection("Items").unwrap().unwrap();
        assert_ne!(active.version_id(), old_version);
        assert_eq!(active.collection_id(), old_collection.collection_id());
        let metadata = BlockMetadata::normal(
            &doc_id_string,
            old_collection.collection_id(),
            "did:key:z6MkrSetMerge",
            Some("peer"),
            false,
        );
        let element = ciborium::Value::Map(vec![(
            ciborium::Value::Text("Int".into()),
            ciborium::Value::Integer(1.into()),
        )]);
        let (cid, block, payload) = add_set_peer(
            &blockstore,
            old_version,
            created_cid,
            2,
            set_peer_operation("Int", vec![element]),
        )
        .await;
        let error = MergeError::from(
            handler
                .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
                .await
                .unwrap_err(),
        );
        assert!(matches!(error, MergeError::BlockDecode(_)), "{error}");
        assert_eq!(
            handler.error_disposition(&error),
            MergeErrorDisposition::Terminal
        );
    })
    .unwrap();
}

/// A set block from a schema version this node does not hold yet may belong
/// to a future declaration, even when the active declaration has another CRDT
/// family, so the merge stays retryable.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_operation_from_an_unheld_version_with_another_family_stays_retryable() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();
        handler
            .db()
            .add_collection(
                &defra_core::RequestContext::ambient(),
                "type Items { floats: [Float64!] }",
            )
            .await
            .unwrap();
        let collection = handler.db().get_collection("Items").unwrap().unwrap();
        let version = collection.version_id().to_string();
        let mut doc = Document::new(collection.schema_arc());
        doc.set("floats", NormalValue::Float64Array(vec![1.0]))
            .unwrap();
        doc.set_collection_version_id(version);
        let (doc_id, _short_id, created) =
            create_doc_locally(&handler, &collection, &mut doc).await;
        let doc_id = doc_id.to_string();
        let metadata = BlockMetadata::normal(
            &doc_id,
            collection.collection_id(),
            "did:key:z6MkrSetMerge",
            Some("peer"),
            false,
        );
        let element = ciborium::Value::Map(vec![(
            ciborium::Value::Text("Float64".into()),
            ciborium::Value::Float(1.0),
        )]);
        let (cid, block, payload) = add_set_peer(
            &blockstore,
            "unknown-schema-version".into(),
            created.cid,
            2,
            set_peer_operation("Float64", vec![element]),
        )
        .await;
        let error = MergeError::from(
            handler
                .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
                .await
                .unwrap_err(),
        );
        assert!(
            matches!(&error, MergeError::MergeFailed(message)
                if message.contains("'floats'") && message.contains("LwwRegister")),
            "{error}"
        );
        assert_eq!(
            handler.error_disposition(&error),
            MergeErrorDisposition::Retryable
        );
    })
    .unwrap();
}

/// A lens that follows the rename `hits` -> `total` in both directions.
#[derive(Default)]
struct RenamingHitsLensStore {
    inner: MemoryTransformStore,
}

#[async_trait]
impl TransformStore for RenamingHitsLensStore {
    fn new_isolated_store(&self) -> Arc<dyn TransformStore> {
        Arc::new(MemoryTransformStore::new())
    }

    async fn add(&self, config: LensConfig) -> lens::Result<TransformId> {
        self.inner.add(config).await
    }

    async fn add_with_id(&self, id: TransformId, config: LensConfig) -> lens::Result<()> {
        self.inner.add_with_id(id, config).await
    }

    async fn list(&self) -> lens::Result<RapidHashMap<String, Vec<LensModule>>> {
        self.inner.list().await
    }

    fn transform(
        &self,
        _id: &TransformId,
        docs: LensDocStream,
    ) -> lens::Result<LensDocResultStream> {
        Ok(Box::pin(docs.map(|mut doc: LensDoc| {
            if let Some(value) = doc.remove("hits") {
                doc.insert("total".to_string(), value);
            }
            Ok(doc)
        })))
    }

    fn inverse(&self, id: &TransformId, docs: LensDocStream) -> lens::Result<LensDocResultStream> {
        let _ = id;
        Ok(Box::pin(docs.map(|mut doc: LensDoc| {
            if let Some(value) = doc.remove("total") {
                doc.insert("hits".to_string(), value);
            }
            Ok(doc)
        })))
    }

    fn has_transform(&self, id: &TransformId) -> bool {
        self.inner.has_transform(id)
    }

    async fn remove(&self, id: &TransformId) -> lens::Result<()> {
        self.inner.remove(id).await
    }
}

/// A counter increment from a held schema version must not merge silently when
/// the field was renamed afterwards: the old field cannot land on the active
/// document, and dropping it would lose the increment.
#[test]
fn a_counter_increment_after_a_field_rename_does_not_merge_silently() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut raw = DB::from_arc(store.clone()).unwrap();
        raw.set_lens_store(Arc::new(RenamingHitsLensStore::default()));
        let db = Arc::new(raw);
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type Counters { hits: Int @crdt(type: "pncounter") }"#,
        )
        .await
        .unwrap();
        let v1 = db.get_collection("Counters").unwrap().unwrap();
        let v1_id = v1.version_id().to_string();
        db.patch_collection(
            &defra_core::RequestContext::default(),
            r#"[{"op":"replace","path":"/Counters/Fields/hits/Name","value":"total"}]"#,
            Some(LensConfig::new(
                "",
                "",
                LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
            )),
        )
        .await
        .unwrap();
        let v2 = db.get_collection("Counters").unwrap().unwrap();
        assert_ne!(v2.version_id(), v1.version_id());

        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let handler = DbMergeHandler::new(db.clone(), blockstore.clone());
        let mut doc = Document::new(v2.schema_arc());
        doc.set("total", NormalValue::Int(10)).unwrap();
        doc.set_collection_version_id(v2.version_id());
        let (doc_id, _short_id, created) = create_doc_locally(&handler, &v2, &mut doc).await;
        let doc_id_string = doc_id.to_string();

        let mut data = Vec::new();
        ciborium::into_writer(&5_i64, &mut data).unwrap();
        let field = Block::new(
            CrdtDelta::Counter(CounterDeltaPayload {
                field_name: "hits".into(),
                collection_version_id: v1_id.clone(),
                priority: 2,
                data,
                nonce: 1,
            }),
            vec![created.cid],
            vec![],
        );
        let field_cid = field.generate_cid().unwrap();
        blockstore
            .put(&field_cid, &field.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let payload = CompositeDeltaPayload {
            collection_version_id: v1_id,
            priority: 2,
            status: 1,
        };
        let composite = Block::new(
            CrdtDelta::Composite(payload.clone()),
            vec![created.cid],
            vec![DAGLink::new("hits", field_cid)],
        );
        let cid = composite.generate_cid().unwrap();
        blockstore
            .put(&cid, &composite.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let metadata = BlockMetadata::normal(
            &doc_id_string,
            v2.collection_id(),
            "did:key:z6MkrCounterRename",
            Some("peer"),
            false,
        );

        let result = handler
            .process_composite_delta(&cid, &composite, &payload, &metadata, false, 0)
            .await;
        let error = match result {
            Ok(outcome) => {
                panic!("a v1 counter increment after a field rename merged silently: {outcome:?}")
            }
            Err(error) => MergeError::from(error),
        };
        assert!(
            matches!(&error, MergeError::MissingMetadata(message) if message.contains("'hits'")),
            "{error}"
        );
        assert_eq!(
            handler.error_disposition(&error),
            MergeErrorDisposition::Retryable
        );

        let reader = db.new_txn(true).await.unwrap();
        let stored = v2
            .get_by_doc_id(
                &reader.datastore().unwrap(),
                &reader.systemstore().unwrap(),
                &DocID::from_string(&doc_id_string).unwrap(),
            )
            .await
            .unwrap()
            .expect("the document exists");
        assert_eq!(stored.get("total"), Some(&NormalValue::Int(10)));
    })
    .unwrap();
}

async fn assert_set_block_on_lww_field_is_terminal(inactive: bool) {
    let (handler, blockstore) = make_handler();
    handler
        .db()
        .add_collection(
            &defra_core::RequestContext::ambient(),
            "type Items { floats: [Float64!] }",
        )
        .await
        .unwrap();
    let original = handler.db().get_collection("Items").unwrap().unwrap();
    let collection_id = original.collection_id().to_string();
    let version = original.version_id().to_string();
    let mut doc = Document::new(original.schema_arc());
    doc.set("floats", NormalValue::Float64Array(vec![1.0]))
        .unwrap();
    doc.set_collection_version_id(version.clone());
    let (doc_id, _short_id, created) = create_doc_locally(&handler, &original, &mut doc).await;
    let doc_id = doc_id.to_string();

    if inactive {
        handler
            .db()
            .patch_collection(
                &defra_core::RequestContext::default(),
                r#"[{"op":"add","path":"/Items/Fields/-","value":{"Name":"extra","Kind":"Int"}}]"#,
                None,
            )
            .await
            .unwrap();
        let active = handler.db().get_collection("Items").unwrap().unwrap();
        assert_ne!(active.version_id(), version);
        assert_eq!(active.collection_id(), collection_id);
    }

    let metadata = BlockMetadata::normal(
        &doc_id,
        &collection_id,
        "did:key:z6MkrSetMerge",
        Some("peer"),
        false,
    );
    let element = ciborium::Value::Map(vec![(
        ciborium::Value::Text("Float64".into()),
        ciborium::Value::Float(1.0),
    )]);
    let (cid, block, payload) = add_set_peer(
        &blockstore,
        version,
        created.cid,
        2,
        set_peer_operation("Float64", vec![element]),
    )
    .await;
    let error = MergeError::from(
        handler
            .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
            .await
            .unwrap_err(),
    );
    assert!(
        matches!(&error, MergeError::UnsupportedDelta(message)
            if message.contains("'floats'")
                && message.contains("LwwRegister")
                && message.contains("set")),
        "{error}"
    );
    assert_eq!(
        handler.error_disposition(&error),
        MergeErrorDisposition::Terminal
    );
}

/// A Set block against a held active LWW declaration is a terminal family
/// conflict.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_block_on_a_held_active_lww_field_is_terminal() {
    workers::block_on(assert_set_block_on_lww_field_is_terminal(false)).unwrap();
}

/// A Set block against a held inactive LWW declaration is a terminal family
/// conflict.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_block_on_a_held_inactive_lww_field_is_terminal() {
    workers::block_on(assert_set_block_on_lww_field_is_terminal(true)).unwrap();
}

/// How a set block fared: applied, retried because the field is missing or
/// because it conflicts, or refused for good as a bad block or as a block of
/// another CRDT family.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SetVerdict {
    Apply,
    RetryMissing,
    RetryConflict,
    TerminalBlock,
    TerminalFamily,
}

const SAME: &str = "floats: [Float64!] @crdt(type: set)";
const WRONG_KIND: &str = "floats: [Int!] @crdt(type: set)";
const WRONG_FAMILY: &str = "floats: [Float64!]";
const RELATION: &str = "floats: Other @primary";
const ABSENT: &str = "";

fn items_sdl(declaration: &str) -> String {
    format!("type Items {{ amount: Int {declaration} }} type Other {{ name: String }}")
}

/// Add `Items` with `declaration`, then, for a held inactive version, replace
/// the field by what `active` declares. Returns the version a block names.
async fn declare_set_items(handler: &DbMergeHandler, declaration: &str, active: &str) -> String {
    let ambient = defra_core::RequestContext::ambient();
    handler
        .db()
        .add_collection(&ambient, &items_sdl(declaration))
        .await
        .unwrap();
    let first = handler.db().get_collection("Items").unwrap().unwrap();
    // Only the last field can be removed, and one patch cannot add it again,
    // so `amount` sorts before `floats` and each change is its own version.
    let mut patches = Vec::new();
    if declaration == active {
        patches.push(serde_json::json!([{
            "op": "add", "path": "/Items/Fields/-", "value": {"Name": "extra", "Kind": "Int"},
        }]));
    } else {
        if declaration != ABSENT {
            patches.push(serde_json::json!([{"op": "remove", "path": "/Items/Fields/floats"}]));
        }
        let field = match active {
            SAME => Some(("[Float64!]", "set")),
            WRONG_KIND => Some(("[Int!]", "set")),
            WRONG_FAMILY => Some(("[Float64!]", "lww")),
            _ => None,
        };
        if let Some((kind, crdt)) = field {
            patches.push(serde_json::json!([{
                "op": "add", "path": "/Items/Fields/-",
                "value": {"Name": "floats", "Kind": kind, "Typ": crdt},
            }]));
        }
    }
    for patch in patches {
        handler
            .db()
            .patch_collection(&ambient, &patch.to_string(), None)
            .await
            .unwrap_or_else(|error| panic!("{declaration:?} -> {active:?}: {error}"));
    }
    let second = handler.db().get_collection("Items").unwrap().unwrap();
    assert_ne!(second.version_id(), first.version_id());
    first.version_id().to_string()
}

fn float_element(value: f64) -> ciborium::Value {
    ciborium::Value::Map(vec![(
        ciborium::Value::Text("Float64".into()),
        ciborium::Value::Float(value),
    )])
}

/// A stored `Items` document and the schema version it is stored under.
async fn read_items(
    handler: &DbMergeHandler,
    collection: &Collection,
    doc_id: &DocID,
    short_id: u64,
) -> (Document, String) {
    let txn = handler.db().new_txn(true).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let doc = collection
        .get_by_doc_id(&datastore, &txn.systemstore().unwrap(), doc_id)
        .await
        .unwrap()
        .expect("the document exists");
    let mut key = format!("/v/{}/", collection.collection_id()).into_bytes();
    key.extend_from_slice(&storage::keys::encode_doc_short_id(short_id));
    let version = datastore.get(&key).await.unwrap().unwrap();
    (doc, String::from_utf8(version.to_vec()).unwrap())
}

/// Replace the stored `floats` state by a set of strings.
async fn store_string_set(handler: &DbMergeHandler, collection: &Collection, short_id: u64) {
    let mut state = Vec::new();
    ciborium::into_writer(
        &serde_json::json!({
            "kind": "String",
            "ops": [vec![0u8; 32]],
            "winners": [{
                "priority": 1,
                "op": 0,
                "present": false,
                "element": {"String": "a"},
            }],
        }),
        &mut state,
    )
    .unwrap();
    let txn = handler.db().new_txn(false).await.unwrap();
    {
        let datastore = txn.datastore().unwrap();
        let key = collection.doc_key(short_id);
        let bytes = datastore.get(&key).await.unwrap().unwrap();
        let mut stored = crdt::stored::StoredDocument::decode(&bytes).unwrap();
        stored
            .fields
            .values_mut()
            .find(|field| field.name == "floats")
            .unwrap()
            .value = state;
        datastore
            .set(&key, &stored.encode().unwrap())
            .await
            .unwrap();
    }
    txn.force_commit().await.unwrap();
}

/// Every combination of the version a set block names, how that version and
/// the active one declare the field, whether the operation is valid, and
/// whether the stored set state holds another element kind. An applied block
/// leaves the document on the active version with its other fields.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_block_is_judged_by_its_own_version_and_lands_in_the_active_one() {
    use SetVerdict::*;
    // The block's own declaration, the active one when it differs in version,
    // whether the stored state conflicts, and the verdict on a valid, a
    // malformed and an invalid operation. An unheld version has no declaration
    // of its own.
    let refused = [TerminalBlock; 3];
    let other_family = [TerminalFamily; 3];
    let missing = [RetryMissing; 3];
    let applied = [Apply, TerminalBlock, TerminalBlock];
    let conflict = [RetryConflict, TerminalBlock, RetryConflict];
    let nowhere_to_land = [RetryMissing, TerminalBlock, TerminalBlock];
    let mut cases = vec![
        ("active", SAME, SAME, false, applied),
        ("active", SAME, SAME, true, conflict),
        ("active", WRONG_KIND, WRONG_KIND, false, refused),
        ("active", WRONG_FAMILY, WRONG_FAMILY, false, other_family),
        ("active", RELATION, RELATION, false, other_family),
        ("active", ABSENT, ABSENT, false, missing),
        ("unheld", SAME, SAME, false, applied),
        ("unheld", SAME, SAME, true, conflict),
        ("unheld", WRONG_KIND, WRONG_KIND, false, conflict),
        (
            "unheld",
            WRONG_FAMILY,
            WRONG_FAMILY,
            false,
            [RetryConflict; 3],
        ),
        ("unheld", RELATION, RELATION, false, [RetryConflict; 3]),
        ("unheld", ABSENT, ABSENT, false, missing),
        ("inactive", SAME, SAME, false, applied),
        ("inactive", SAME, SAME, true, conflict),
        ("inactive", SAME, WRONG_KIND, false, nowhere_to_land),
        ("inactive", SAME, WRONG_KIND, true, nowhere_to_land),
        ("inactive", SAME, WRONG_FAMILY, false, nowhere_to_land),
        ("inactive", SAME, ABSENT, false, nowhere_to_land),
        ("inactive", RELATION, RELATION, false, other_family),
    ];
    for active in [SAME, WRONG_KIND, WRONG_FAMILY, ABSENT] {
        cases.push(("inactive", WRONG_KIND, active, false, refused));
        cases.push(("inactive", WRONG_FAMILY, active, false, other_family));
        cases.push(("inactive", ABSENT, active, false, missing));
    }
    let operations = [
        set_peer_operation("Float64", vec![float_element(2.0)]),
        vec![0xff],
        set_peer_operation("Float64", vec![float_element(f64::NAN)]),
    ];
    workers::block_on(async {
        for (version, exact, active, conflicting, verdicts) in cases {
            for (operation, expected) in operations.iter().zip(verdicts) {
                let case = format!(
                    "{version} block, own {exact:?}, active {active:?}, \
                     conflicting state {conflicting}, {operation:x?}"
                );
                let (handler, blockstore) = make_handler();
                let named = if version == "inactive" {
                    declare_set_items(&handler, exact, active).await
                } else {
                    handler
                        .db()
                        .add_collection(&defra_core::RequestContext::ambient(), &items_sdl(active))
                        .await
                        .unwrap();
                    let held = handler.db().get_collection("Items").unwrap().unwrap();
                    match version {
                        "unheld" => "unknown-schema-version".to_string(),
                        _ => held.version_id().to_string(),
                    }
                };
                let collection = handler.db().get_collection("Items").unwrap().unwrap();
                let has_extra = collection.schema().field_by_name("extra").is_some();
                let mut doc = Document::new(collection.schema_arc());
                doc.set("amount", NormalValue::Int(1)).unwrap();
                if has_extra {
                    doc.set("extra", NormalValue::Int(7)).unwrap();
                }
                if conflicting {
                    let value = if active == SAME {
                        NormalValue::Float64Array(vec![1.0])
                    } else {
                        NormalValue::IntArray(vec![1])
                    };
                    doc.set("floats", value).unwrap();
                }
                doc.set_collection_version_id(collection.version_id());
                let (doc_id, short_id, created) =
                    create_doc_locally(&handler, &collection, &mut doc).await;
                if conflicting {
                    store_string_set(&handler, &collection, short_id).await;
                }
                let doc_id_string = doc_id.to_string();
                let metadata = BlockMetadata::normal(
                    &doc_id_string,
                    collection.collection_id(),
                    "did:key:z6MkrSetMerge",
                    Some("peer"),
                    false,
                );
                let (cid, block, payload) = add_set_peer(
                    &blockstore,
                    named.clone(),
                    created.cid,
                    2,
                    operation.clone(),
                )
                .await;
                let verdict = match handler
                    .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
                    .await
                {
                    Ok(MergeOutcome::Merged) => Apply,
                    Ok(outcome) => panic!("{case}: {outcome:?}"),
                    Err(error) => {
                        let error = MergeError::from(error);
                        match (handler.error_disposition(&error), &error) {
                            (MergeErrorDisposition::Retryable, MergeError::MissingMetadata(_)) => {
                                RetryMissing
                            }
                            (MergeErrorDisposition::Retryable, MergeError::MergeFailed(_)) => {
                                RetryConflict
                            }
                            (MergeErrorDisposition::Terminal, MergeError::BlockDecode(_)) => {
                                TerminalBlock
                            }
                            (MergeErrorDisposition::Terminal, MergeError::UnsupportedDelta(_)) => {
                                TerminalFamily
                            }
                            _ => panic!("{case}: {error}"),
                        }
                    }
                };
                assert_eq!(verdict, expected, "{case}");
                if verdict != Apply {
                    continue;
                }

                let assert_stored = async |floats: Vec<f64>| {
                    let (stored, stored_version) =
                        read_items(&handler, &collection, &doc_id, short_id).await;
                    assert_eq!(stored_version, collection.version_id(), "{case}");
                    assert_eq!(stored.get("amount"), Some(&NormalValue::Int(1)), "{case}");
                    assert_eq!(
                        stored.get("extra"),
                        has_extra.then_some(&NormalValue::Int(7)),
                        "{case}"
                    );
                    assert_eq!(
                        stored.get("floats"),
                        Some(&NormalValue::Float64Array(floats)),
                        "{case}"
                    );
                };
                assert_stored(vec![2.0]).await;

                let (next_cid, next, next_payload) = add_set_peer(
                    &blockstore,
                    named,
                    created.cid,
                    3,
                    set_peer_operation("Float64", vec![float_element(3.0)]),
                )
                .await;
                handler
                    .process_composite_delta(&next_cid, &next, &next_payload, &metadata, false, 0)
                    .await
                    .unwrap();
                assert_stored(vec![2.0, 3.0]).await;

                DbMergeHandler::new(handler.db().clone(), blockstore.clone())
                    .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
                    .await
                    .unwrap();
                assert_stored(vec![2.0, 3.0]).await;
            }
        }
    })
    .unwrap();
}

/// A document stored under an older version stays there when a set block names
/// that version or one this node does not hold, keeps what the block wrote, and
/// a replay changes nothing.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_block_lands_on_a_document_stored_under_an_older_version() {
    workers::block_on(async {
        for held in [true, false] {
            let (handler, blockstore) = make_handler();
            let older = declare_set_items(&handler, SAME, SAME).await;
            let collection = handler.db().get_collection("Items").unwrap().unwrap();
            let first = handler
                .db()
                .get_collection_by_version_id_full(&older)
                .await
                .unwrap()
                .unwrap();
            let mut doc = Document::new(first.schema_arc());
            doc.set("amount", NormalValue::Int(1)).unwrap();
            doc.set_collection_version_id(older.clone());
            let (doc_id, short_id, created) = create_doc_locally(&handler, &first, &mut doc).await;
            let (_, version) = read_items(&handler, &collection, &doc_id, short_id).await;
            assert_eq!(version, older);
            let named = if held {
                older.clone()
            } else {
                "unknown-schema-version".into()
            };
            let doc_id_string = doc_id.to_string();
            let metadata = BlockMetadata::normal(
                &doc_id_string,
                collection.collection_id(),
                "did:key:z6MkrSetMerge",
                Some("peer"),
                false,
            );
            for (priority, element, expected) in [(2, 2.0, vec![2.0]), (3, 3.0, vec![2.0, 3.0])] {
                let (cid, block, payload) = add_set_peer(
                    &blockstore,
                    named.clone(),
                    created.cid,
                    priority,
                    set_peer_operation("Float64", vec![float_element(element)]),
                )
                .await;
                for _ in 0..2 {
                    DbMergeHandler::new(handler.db().clone(), blockstore.clone())
                        .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
                        .await
                        .unwrap();
                    let (stored, version) =
                        read_items(&handler, &collection, &doc_id, short_id).await;
                    assert_eq!(version, older, "held: {held}");
                    assert_eq!(stored.get("amount"), Some(&NormalValue::Int(1)));
                    assert_eq!(
                        stored.get("floats"),
                        Some(&NormalValue::Float64Array(expected.clone())),
                        "held: {held}"
                    );
                }
            }
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_block_preserves_a_compatible_stored_layout_and_uses_active_for_an_absent_field() {
    workers::block_on(async {
        for declaration in [SAME, ABSENT, RELATION] {
            let (handler, blockstore) = make_handler();
            let older = declare_set_items(&handler, declaration, SAME).await;
            let first = handler.db().get_collection_by_version_id_full(&older).await.unwrap().unwrap();
            let stored = if declaration == SAME {
                let stored = handler.db().get_collection("Items").unwrap().unwrap();
                handler.db().patch_collection(&defra_core::RequestContext::ambient(),
                    r#"[{"op":"add","path":"/Items/Fields/-","value":{"Name":"later","Kind":"Int"}}]"#, None)
                    .await.unwrap();
                stored
            } else {
                first
            };
            let active = handler.db().get_collection("Items").unwrap().unwrap();
            let mut doc = Document::new(stored.schema_arc());
            doc.set("amount", NormalValue::Int(1)).unwrap();
            if declaration == SAME {
                doc.set("extra", NormalValue::Int(99)).unwrap();
            }
            doc.set_collection_version_id(stored.version_id().to_string());
            let (id, short_id, created) = create_doc_locally(&handler, &stored, &mut doc).await;
            let doc_id = id.to_string();
            let metadata = BlockMetadata::normal(&doc_id, active.collection_id(),
                "did:key:z6MkrSetMerge", Some("peer"), false);
            let version = if declaration == SAME { older } else { "unknown-schema-version".into() };
            let (cid, block, payload) = add_set_peer(&blockstore, version, created.cid, 2,
                set_peer_operation("Float64", vec![float_element(2.0)])).await;
            handler.process_composite_delta(&cid, &block, &payload, &metadata, false, 0).await.unwrap();
            let (result, landed) = read_items(&handler, &active, &id, short_id).await;
            assert_eq!(result.get("floats"), Some(&NormalValue::Float64Array(vec![2.0])));
            assert_eq!(result.get("amount"), Some(&NormalValue::Int(1)));
            if declaration == SAME {
                assert_eq!(landed, stored.version_id());
                assert_eq!(result.get("extra"), Some(&NormalValue::Int(99)));
            } else {
                assert_eq!(landed, active.version_id());
            }
        }
    }).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_remove_survives_a_change_of_part_ids_and_an_older_add() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();
        let older = declare_set_items(&handler, SAME, SAME).await;
        let first = handler
            .db()
            .get_collection_by_version_id_full(&older)
            .await
            .unwrap()
            .unwrap();
        let active = handler.db().get_collection("Items").unwrap().unwrap();
        let mut doc = Document::new(first.schema_arc());
        doc.set("amount", NormalValue::Int(1)).unwrap();
        doc.set("floats", NormalValue::Float64Array(vec![1.0]))
            .unwrap();
        doc.set_collection_version_id(older.clone());
        let (id, short_id, created) = create_doc_locally(&handler, &first, &mut doc).await;
        let doc_id = id.to_string();
        let metadata = BlockMetadata::normal(
            &doc_id,
            active.collection_id(),
            "did:key:z6MkrSetMerge",
            Some("peer"),
            false,
        );
        let operations = [
            (
                older.clone(),
                3,
                set_peer_edits("Float64", Vec::new(), vec![float_element(1.0)]),
            ),
            (
                active.version_id().to_string(),
                4,
                set_peer_operation("Float64", vec![float_element(2.0)]),
            ),
            (
                older,
                2,
                set_peer_operation("Float64", vec![float_element(1.0)]),
            ),
        ];
        for (version, priority, data) in operations {
            let (cid, block, payload) =
                add_set_peer(&blockstore, version, created.cid, priority, data).await;
            handler
                .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
                .await
                .unwrap();
            if priority == 3 {
                // Force a layout change before the stale add arrives. The
                // removal must survive even though the field gets a new ID.
                let mut five = Vec::new();
                ciborium::into_writer(&5i64, &mut five).unwrap();
                let extra = Block::new(
                    CrdtDelta::Lww(LwwDeltaPayload {
                        field_name: "extra".into(),
                        collection_version_id: active.version_id().to_string(),
                        priority: 4,
                        data: five,
                    }),
                    vec![created.cid],
                    vec![],
                );
                let extra_cid = extra.generate_cid().unwrap();
                blockstore
                    .put(&extra_cid, &extra.to_dag_cbor().unwrap())
                    .await
                    .unwrap();

                let next = CompositeDeltaPayload {
                    collection_version_id: active.version_id().to_string(),
                    priority: 4,
                    status: 1,
                };
                let update = Block::new(
                    CrdtDelta::Composite(next.clone()),
                    vec![cid],
                    vec![DAGLink::new("extra", extra_cid)],
                );
                let root = update.generate_cid().unwrap();
                blockstore
                    .put(&root, &update.to_dag_cbor().unwrap())
                    .await
                    .unwrap();
                handler
                    .process_composite_delta(&root, &update, &next, &metadata, false, 0)
                    .await
                    .unwrap();
                let (moved, version) = read_items(&handler, &active, &id, short_id).await;
                assert_eq!(version, active.version_id());
                assert_eq!(moved.get("extra"), Some(&NormalValue::Int(5)));
            }
        }
        let (result, _) = read_items(&handler, &active, &id, short_id).await;
        assert_eq!(
            result.get("floats"),
            Some(&NormalValue::Float64Array(vec![2.0]))
        );
    })
    .unwrap();
}

/// A composite from an older version that writes a set and a last-write-wins
/// field leaves the document on the active version, with both writes and the
/// field the older version does not declare.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn an_older_composite_with_a_set_and_an_lww_write_keeps_the_newer_fields() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();
        let older = declare_set_items(&handler, SAME, SAME).await;
        let collection = handler.db().get_collection("Items").unwrap().unwrap();
        let mut doc = Document::new(collection.schema_arc());
        doc.set("amount", NormalValue::Int(1)).unwrap();
        doc.set("extra", NormalValue::Int(7)).unwrap();
        doc.set_collection_version_id(collection.version_id());
        let (doc_id, short_id, created) = create_doc_locally(&handler, &collection, &mut doc).await;

        let mut five = Vec::new();
        ciborium::into_writer(&5i64, &mut five).unwrap();
        let amount = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "amount".into(),
                collection_version_id: older.clone(),
                priority: 2,
                data: five,
            }),
            vec![created.cid],
            vec![],
        );
        let amount_cid = amount.generate_cid().unwrap();
        blockstore
            .put(&amount_cid, &amount.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let (_, set_only, payload) = add_set_peer(
            &blockstore,
            older,
            created.cid,
            2,
            set_peer_operation("Float64", vec![float_element(2.0)]),
        )
        .await;
        let mut links = vec![DAGLink::new("amount", amount_cid)];
        links.extend(set_only.links.clone().unwrap());
        let block = Block::new(
            CrdtDelta::Composite(payload.clone()),
            vec![created.cid],
            links,
        );
        let cid = block.generate_cid().unwrap();
        blockstore
            .put(&cid, &block.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let doc_id_string = doc_id.to_string();
        let metadata = BlockMetadata::normal(
            &doc_id_string,
            collection.collection_id(),
            "did:key:z6MkrSetMerge",
            Some("peer"),
            false,
        );
        handler
            .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
            .await
            .unwrap();

        let (stored, version) = read_items(&handler, &collection, &doc_id, short_id).await;
        assert_eq!(version, collection.version_id());
        assert_eq!(stored.get("amount"), Some(&NormalValue::Int(5)));
        assert_eq!(stored.get("extra"), Some(&NormalValue::Int(7)));
        assert_eq!(
            stored.get("floats"),
            Some(&NormalValue::Float64Array(vec![2.0]))
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_write_keeps_a_sibling_added_by_the_newer_version() {
    workers::block_on(async {
        for second_set in [false, true] {
            let (handler, blockstore) = make_handler();
            let older = declare_set_items(&handler, SAME, SAME).await;
            if second_set {
                let patch = serde_json::json!([{
                    "op":"add", "path":"/Items/Fields/-",
                    "value":{"Name":"tags","Kind":"[Float64!]","Typ":"set"}
                }]);
                handler
                    .db()
                    .patch_collection(
                        &defra_core::RequestContext::ambient(),
                        &patch.to_string(),
                        None,
                    )
                    .await
                    .unwrap();
            }
            let collection = handler.db().get_collection("Items").unwrap().unwrap();
            let first = handler
                .db()
                .get_collection_by_version_id_full(&older)
                .await
                .unwrap()
                .unwrap();
            let mut doc = Document::new(first.schema_arc());
            doc.set("amount", NormalValue::Int(1)).unwrap();

            doc.set_collection_version_id(older);
            let (doc_id, short_id, created) = create_doc_locally(&handler, &first, &mut doc).await;

            let (name, delta, expected) = if second_set {
                (
                    "tags",
                    CrdtDelta::Set(SetDeltaPayload {
                        field_name: "tags".into(),
                        collection_version_id: collection.version_id().to_string(),
                        priority: 2,
                        data: set_peer_operation("Float64", vec![float_element(5.0)]),
                    }),
                    NormalValue::Float64Array(vec![5.0]),
                )
            } else {
                let mut five = Vec::new();
                ciborium::into_writer(&5i64, &mut five).unwrap();
                (
                    "extra",
                    CrdtDelta::Lww(LwwDeltaPayload {
                        field_name: "extra".into(),
                        collection_version_id: collection.version_id().to_string(),
                        priority: 2,
                        data: five,
                    }),
                    NormalValue::Int(5),
                )
            };
            let sibling = Block::new(delta, vec![created.cid], vec![]);
            let sibling_cid = sibling.generate_cid().unwrap();
            blockstore
                .put(&sibling_cid, &sibling.to_dag_cbor().unwrap())
                .await
                .unwrap();
            let (_, set_only, payload) = add_set_peer(
                &blockstore,
                collection.version_id().to_string(),
                created.cid,
                2,
                set_peer_operation("Float64", vec![float_element(2.0)]),
            )
            .await;
            let mut links = vec![DAGLink::new(name, sibling_cid)];
            links.extend(set_only.links.clone().unwrap());
            let block = Block::new(
                CrdtDelta::Composite(payload.clone()),
                vec![created.cid],
                links,
            );
            let cid = block.generate_cid().unwrap();
            blockstore
                .put(&cid, &block.to_dag_cbor().unwrap())
                .await
                .unwrap();
            let doc_id_string = doc_id.to_string();
            let metadata = BlockMetadata::normal(
                &doc_id_string,
                collection.collection_id(),
                "did:key:z6MkrSetMerge",
                Some("peer"),
                false,
            );
            handler
                .process_composite_delta(&cid, &block, &payload, &metadata, false, 0)
                .await
                .unwrap();

            let (stored, version) = read_items(&handler, &collection, &doc_id, short_id).await;
            assert_eq!(version, collection.version_id());
            assert_eq!(stored.get("amount"), Some(&NormalValue::Int(1)));
            assert_eq!(stored.get(name), Some(&expected));
            assert_eq!(
                stored.get("floats"),
                Some(&NormalValue::Float64Array(vec![2.0]))
            );
        }
    })
    .unwrap();
}

/// A block of any other family is judged by the active declaration, also when
/// it names a held version that does not declare the field.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_text_block_naming_an_older_version_does_not_land_on_an_lww_field() {
    workers::block_on(async {
        let (handler, blockstore) = make_handler();
        let ambient = defra_core::RequestContext::ambient();
        handler
            .db()
            .add_collection(&ambient, "type Items { keep: Int }")
            .await
            .unwrap();
        let old = handler.db().get_collection("Items").unwrap().unwrap();
        handler
            .db()
            .patch_collection(
                &ambient,
                r#"[{"op":"add","path":"/Items/Fields/-","value":{"Name":"x","Kind":"String"}}]"#,
                None,
            )
            .await
            .unwrap();
        let active = handler.db().get_collection("Items").unwrap().unwrap();
        let mut doc = Document::new(active.schema_arc());
        doc.set("keep", NormalValue::Int(1)).unwrap();
        doc.set_collection_version_id(active.version_id());
        let (doc_id, _short_id, created) = create_doc_locally(&handler, &active, &mut doc).await;
        let doc_id = doc_id.to_string();
        let field = Block::new(
            CrdtDelta::Text(TextDeltaPayload {
                field_name: "x".into(),
                collection_version_id: old.version_id().to_string(),
                priority: 2,
                data: vec![0xff],
            }),
            vec![created.cid],
            vec![],
        );
        let field_cid = field.generate_cid().unwrap();
        blockstore
            .put(&field_cid, &field.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let payload = CompositeDeltaPayload {
            collection_version_id: old.version_id().to_string(),
            priority: 2,
            status: 1,
        };
        let composite = Block::new(
            CrdtDelta::Composite(payload.clone()),
            vec![created.cid],
            vec![DAGLink::new("x", field_cid)],
        );
        let cid = composite.generate_cid().unwrap();
        blockstore
            .put(&cid, &composite.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let metadata = BlockMetadata::normal(
            &doc_id,
            active.collection_id(),
            "did:key:z6MkrSetMerge",
            Some("peer"),
            false,
        );
        let error = MergeError::from(
            handler
                .process_composite_delta(&cid, &composite, &payload, &metadata, false, 0)
                .await
                .unwrap_err(),
        );
        assert!(matches!(error, MergeError::UnsupportedDelta(_)), "{error}");
        assert_eq!(
            handler.error_disposition(&error),
            MergeErrorDisposition::Terminal
        );
    })
    .unwrap();
}
