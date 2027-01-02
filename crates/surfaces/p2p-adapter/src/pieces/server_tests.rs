use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use acp::Identity;
use async_trait::async_trait;
use db::{AutoCommitMutator, DB};
use defra_core::encryption::EncryptionConfig;
use defra_core::{BlobValue, CrdtDelta, ListRoot, RequestContext};
use document::{Document, NormalValue};
use p2p::access::{
    BlockAcpMeta, BlockClass, BlockClassifier, BlockReadGate, LateBoundServeAcp, PeerReadGate,
    PeerReadVerdict, ReplicatorRegistry, ReplyBudget, ServeAcp,
};
use p2p::peer_identity::PeerIdentityResolver;
use p2p::transport::PeerId;
use p2p::{ReplicationFilter, ReplicationFilters, ReplicatorInfo};
use query::mutator::DocMutator;
use regolith::sync::{Mutex, OnceCell};
use storage::keys::PieceOwnerKey;
use storage::stores::piece_layout::CAP;
use storage::stores::sealed_range::{sealed_len, BLOCK};
use storage::RegolithStore;

use super::server::LatePeerReads;
use super::{PieceReply, PieceRequest, PieceServer, Want};
use crate::read_gate::DbBlockClassifier;

pub(crate) const SDL: &str = "type Recording { title: String audio: Blob }";
pub(crate) const LARGE: usize = 200 * 1024;
pub(crate) const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const PEER: &str = "peer-a";
const RANGE: u64 = 64 * 1024;

fn peer() -> PeerId {
    PeerId::new(PEER.to_string())
}

pub(crate) fn bytes(len: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as u8
        })
        .collect()
}

fn parsed(sdl: &str) -> schema::CollectionVersion {
    query::parse_sdl(sdl).unwrap().remove(0)
}

pub(crate) async fn node(sdl: &str) -> (Arc<DB>, Arc<blockstore::DefraBlockstore>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    db.add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();
    (db, Arc::new(blockstore::DefraBlockstore::new(store, false)))
}

pub(crate) struct Created {
    pub(crate) doc_id: String,
    pub(crate) audio_block: cid::Cid,
    /// The value's list, or one nothing names when the value is inline.
    pub(crate) root: ListRoot,
}

pub(crate) async fn create_recording(db: &Arc<DB>, title: &str, audio: &[u8]) -> Created {
    create_as(db, SDL, "audio", &RequestContext::ambient(), title, audio).await
}

pub(crate) async fn create_as(
    db: &Arc<DB>,
    sdl: &str,
    link: &str,
    context: &RequestContext,
    title: &str,
    audio: &[u8],
) -> Created {
    let mut doc = Document::new(parsed(sdl));
    doc.set("title", NormalValue::String(title.to_owned()))
        .unwrap();
    doc.set(
        "audio",
        NormalValue::Blob(BlobValue::inline(audio.to_vec())),
    )
    .unwrap();
    let created = AutoCommitMutator::new(Arc::clone(db))
        .create_as(context, "Recording", doc)
        .await
        .unwrap();
    let commit =
        defra_core::Block::from_dag_cbor(created.commit_block.as_deref().unwrap()).unwrap();
    let audio_block = commit
        .links
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.name == link)
        .expect("the composite links its audio field block")
        .link;
    let stored = AutoCommitMutator::new(Arc::clone(db))
        .get_for_update("Recording", &created.doc_id)
        .await
        .unwrap()
        .expect("the document is stored");
    let root = match stored.get("audio") {
        Some(NormalValue::Blob(blob)) => blob.pieces_root(),
        other => panic!("audio is not a blob: {other:?}"),
    };
    Created {
        doc_id: created.doc_id.to_string(),
        audio_block,
        root: root.unwrap_or_else(|| ListRoot::of(b"an inline value has no list")),
    }
}

pub(crate) async fn stored_block(db: &Arc<DB>, cid: &cid::Cid) -> Vec<u8> {
    let txn = db.new_txn(true).await.unwrap();
    let data = txn
        .blockstore()
        .unwrap()
        .get(&cid.to_bytes())
        .await
        .unwrap()
        .unwrap()
        .to_vec();
    let _ = txn.discard();
    data
}

pub(crate) fn pieces_root_of(block: &[u8]) -> Option<ListRoot> {
    let block = defra_core::Block::from_dag_cbor(block).ok()?;
    let CrdtDelta::Lww(delta) = block.delta else {
        return None;
    };
    BlobValue::from_cbor(&delta.data).ok()?.pieces_root()
}

/// A gate that allows the documents it was told to, and records every question.
#[derive(Default)]
pub(crate) struct RecordingGate {
    readable: Mutex<Vec<String>>,
    asked: Mutex<Vec<Vec<String>>>,
}

impl RecordingGate {
    pub(crate) async fn allow(&self, doc_id: &str) {
        self.readable.lock().await.push(doc_id.to_string());
    }

    async fn revoke_all(&self) {
        self.readable.lock().await.clear();
    }

    async fn asked(&self) -> Vec<Vec<String>> {
        self.asked.lock().await.clone()
    }
}

#[async_trait]
impl BlockReadGate for RecordingGate {
    async fn may_read(&self, _identity: &Identity, meta: &BlockAcpMeta) -> bool {
        self.asked.lock().await.push(meta.doc_ids.clone());
        let readable = self.readable.lock().await;
        meta.doc_ids.iter().any(|id| readable.contains(id))
    }
}

/// The app's check: refuses while told to, and records every question.
#[derive(Default)]
struct AppGate {
    refuses: AtomicBool,
    asked: Mutex<Vec<(String, String, Option<String>)>>,
}

impl AppGate {
    fn refuse(&self, refuses: bool) {
        self.refuses.store(refuses, Ordering::Relaxed);
    }

    async fn asked(&self) -> Vec<(String, String, Option<String>)> {
        self.asked.lock().await.clone()
    }
}

#[async_trait]
impl PeerReadGate for AppGate {
    async fn governs(&self, _collection_id: &str) -> bool {
        true
    }

    async fn decide(
        &self,
        peer_id: &str,
        collection_id: &str,
        doc_id: Option<&str>,
        _budget: &ReplyBudget,
    ) -> PeerReadVerdict {
        self.asked.lock().await.push((
            peer_id.to_string(),
            collection_id.to_string(),
            doc_id.map(str::to_owned),
        ));
        if self.refuses.load(Ordering::Relaxed) {
            PeerReadVerdict::Refused
        } else {
            PeerReadVerdict::Allowed
        }
    }
}

struct FixedResolver {
    did: Option<String>,
}

#[async_trait]
impl PeerIdentityResolver for FixedResolver {
    async fn resolve(&self, _peer: &PeerId) -> Option<identity::Did> {
        self.did
            .as_deref()
            .and_then(|did| identity::Did::new(did).ok())
    }
}

/// The node's own classifier, counting the blocks it was handed.
struct CountingClassifier {
    inner: Arc<dyn BlockClassifier>,
    blocks: Arc<AtomicUsize>,
}

#[async_trait]
impl BlockClassifier for CountingClassifier {
    async fn classify(&self, cid: &cid::Cid, data: &[u8]) -> BlockClass {
        self.blocks.fetch_add(1, Ordering::Relaxed);
        self.inner.classify(cid, data).await
    }

    async fn classify_indexed(&self, cid: &cid::Cid) -> Option<BlockClass> {
        self.inner.classify_indexed(cid).await
    }
}

pub(crate) struct Harness {
    pub(crate) db: Arc<DB>,
    pub(crate) gate: Arc<RecordingGate>,
    pub(crate) server: PieceServer,
    /// How many blocks the server read to answer.
    blocks_read: Arc<AtomicUsize>,
}

async fn harness(resolver: Option<&str>, replicator: Option<ReplicatorInfo>) -> Harness {
    harness_with(SDL, resolver, replicator).await
}

pub(crate) async fn harness_with(
    sdl: &str,
    resolver: Option<&str>,
    replicator: Option<ReplicatorInfo>,
) -> Harness {
    harness_asking(sdl, resolver, replicator, None).await
}

async fn harness_asking(
    sdl: &str,
    resolver: Option<&str>,
    replicator: Option<ReplicatorInfo>,
    peer_reads: Option<Arc<dyn PeerReadGate>>,
) -> Harness {
    let late = Arc::new(OnceCell::new());
    assert!(late.set(peer_reads).is_ok());
    harness_late(sdl, resolver, replicator, late).await
}

async fn harness_late(
    sdl: &str,
    resolver: Option<&str>,
    replicator: Option<ReplicatorInfo>,
    peer_reads: LatePeerReads,
) -> Harness {
    let (db, blocks) = node(sdl).await;
    let blocks_read = Arc::new(AtomicUsize::new(0));
    let classifier = Arc::new(CountingClassifier {
        inner: DbBlockClassifier::new_arc(Arc::clone(&db)),
        blocks: blocks_read.clone(),
    });
    let gate = Arc::new(RecordingGate::default());
    let serve = Arc::new(LateBoundServeAcp::new());
    serve.set(ServeAcp {
        resolver: Arc::new(FixedResolver {
            did: resolver.map(str::to_owned),
        }),
        gate: gate.clone(),
    });
    let registry = Arc::new(ReplicatorRegistry::new());
    if let Some(info) = replicator {
        registry.set_replicator_info(info);
    }
    let replicators = Arc::new(OnceCell::new());
    assert!(replicators.set(registry).is_ok());
    let merges = Arc::new(OnceCell::new());
    assert!(merges
        .set(Arc::new(db::merge::DbMergeHandler::new(db.clone(), blocks)))
        .is_ok());
    let server = PieceServer::new(
        db.clone(),
        classifier,
        serve,
        replicators,
        merges,
        peer_reads,
    );
    Harness {
        db,
        gate,
        server,
        blocks_read,
    }
}

async fn reader_harness() -> Harness {
    harness(Some(OWNER), None).await
}

fn refused_text(doc_id: &str) -> PieceReply {
    PieceReply::Refused(format!("document not found or not authorized: {doc_id}"))
}

fn request(doc_id: &str, value: &Created, want: Want) -> PieceRequest {
    PieceRequest::new(doc_id, value.audio_block, value.root.to_cid(), want)
}

async fn collection_id(db: &Arc<DB>) -> String {
    db.get_collection("Recording")
        .unwrap()
        .unwrap()
        .collection_id()
        .to_string()
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.access.check")]
async fn a_reader_gets_the_list_and_every_range_joins_to_the_value() {
    let h = reader_harness().await;
    let data = bytes(LARGE);
    let created = create_recording(&h.db, "talk", &data).await;
    let doc_id = created.doc_id.as_str();
    h.gate.allow(doc_id).await;

    let reply = h
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    let PieceReply::Bytes(list_bytes) = reply else {
        panic!("the reader is served the list, got {reply:?}");
    };
    let block = stored_block(&h.db, &created.audio_block).await;
    let root = pieces_root_of(&block).expect("the value names its list");
    let list = h.db.piece_store().get_list(root).await.unwrap().unwrap();
    assert_eq!(list_bytes, list.encode());

    let mut joined = Vec::new();
    let mut start = 0u64;
    while start < LARGE as u64 {
        let end = (start + RANGE).min(LARGE as u64);
        let reply = h
            .server
            .answer(
                &peer(),
                request(doc_id, &created, Want::Stored { start, end }),
            )
            .await;
        let PieceReply::Bytes(chunk) = reply else {
            panic!("the range {start}..{end} is served, got {reply:?}");
        };
        assert_eq!(chunk.len() as u64, end - start);
        joined.extend_from_slice(&chunk);
        start = end;
    }
    assert_eq!(joined, data);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.access.refused")]
async fn a_peer_without_access_is_refused_with_the_same_text() {
    let h = reader_harness().await;
    let created = create_recording(&h.db, "talk", &bytes(LARGE)).await;
    let other = create_recording(&h.db, "other", &bytes(LARGE + 7)).await;
    let doc_id = created.doc_id.as_str();
    let peer = peer();

    let denied = h
        .server
        .answer(&peer, request(doc_id, &created, Want::List))
        .await;
    assert_eq!(denied, refused_text(doc_id));

    let unknown_doc = h
        .server
        .answer(&peer, request("no-such-doc", &created, Want::List))
        .await;
    assert_eq!(unknown_doc, refused_text("no-such-doc"));
    assert_eq!(
        h.blocks_read.load(Ordering::Relaxed),
        0,
        "a refusal reads no block"
    );

    let missing_block = defra_core::block::generate_cid_from_bytes(b"not a stored block").unwrap();
    let unknown_block = h
        .server
        .answer(
            &peer,
            PieceRequest::new(doc_id, missing_block, created.root.to_cid(), Want::List),
        )
        .await;
    assert_eq!(unknown_block, refused_text(doc_id));

    h.gate.allow(doc_id).await;
    let foreign_block = h
        .server
        .answer(&peer, request(doc_id, &other, Want::List))
        .await;
    assert_eq!(foreign_block, refused_text(doc_id));
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.access.owner")]
async fn a_shared_block_asks_the_gate_about_the_named_document_only() {
    let h = reader_harness().await;
    let data = bytes(LARGE);
    let first = create_recording(&h.db, "first", &data).await;
    let second = create_recording(&h.db, "second", &data).await;
    assert_eq!(first.audio_block, second.audio_block);
    h.gate.allow(&first.doc_id).await;
    let peer = peer();

    let other = h
        .server
        .answer(&peer, request(&second.doc_id, &first, Want::List))
        .await;
    assert_eq!(other, refused_text(&second.doc_id));
    assert_eq!(
        h.gate.asked().await,
        vec![vec![second.doc_id.clone()]],
        "the gate is asked about the named document alone"
    );

    let mine = h
        .server
        .answer(&peer, request(&first.doc_id, &first, Want::List))
        .await;
    assert!(matches!(mine, PieceReply::Bytes(_)), "got {mine:?}");
    assert_eq!(
        h.gate.asked().await.last().unwrap(),
        &vec![first.doc_id.clone()]
    );
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.access.revoked")]
async fn access_revoked_between_two_requests_refuses_the_second() {
    let h = reader_harness().await;
    let created = create_recording(&h.db, "talk", &bytes(LARGE)).await;
    let doc_id = created.doc_id.as_str();
    h.gate.allow(doc_id).await;
    let peer = peer();
    let want = Want::Stored {
        start: 0,
        end: RANGE,
    };

    let first = h
        .server
        .answer(&peer, request(doc_id, &created, want))
        .await;
    assert!(matches!(first, PieceReply::Bytes(_)), "got {first:?}");

    h.gate.revoke_all().await;
    let second = h
        .server
        .answer(&peer, request(doc_id, &created, want))
        .await;
    assert_eq!(second, refused_text(doc_id));
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.access.possession")]
async fn an_allowed_document_without_an_ownership_record_is_missing() {
    let h = reader_harness().await;
    let created = create_recording(&h.db, "talk", &bytes(LARGE)).await;
    let doc_id = created.doc_id.as_str();
    h.gate.allow(doc_id).await;
    let block = stored_block(&h.db, &created.audio_block).await;
    let root = pieces_root_of(&block).expect("the value names its list");

    let txn = h.db.new_txn(false).await.unwrap();
    txn.systemstore()
        .unwrap()
        .delete(&PieceOwnerKey::bytes_for(
            &root.to_cid().to_string(),
            doc_id,
        ))
        .await
        .unwrap();
    txn.commit().await.unwrap();

    let reply = h
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    assert_eq!(reply, PieceReply::Missing);
}

#[nuclei::test]
async fn a_value_held_in_part_is_served_in_part() {
    let h = reader_harness().await;
    let created = create_recording(&h.db, "talk", &bytes(LARGE)).await;
    let doc_id = created.doc_id.as_str();
    h.gate.allow(doc_id).await;
    let block = stored_block(&h.db, &created.audio_block).await;
    let root = pieces_root_of(&block).expect("the value names its list");

    let txn = h.db.new_txn(false).await.unwrap();
    txn.systemstore()
        .unwrap()
        .delete(&PieceOwnerKey::bytes_for(
            &root.to_cid().to_string(),
            doc_id,
        ))
        .await
        .unwrap();
    txn.commit().await.unwrap();

    let store = h.db.piece_store();
    let list = store.get_list(root).await.unwrap().unwrap();
    store.put_list_for(doc_id, &list).await.unwrap();
    let list_reply = h
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    assert_eq!(list_reply, PieceReply::Bytes(list.encode()));
    let head = Want::Stored { start: 0, end: 10 };
    let reply = h
        .server
        .answer(&peer(), request(doc_id, &created, head))
        .await;
    assert_eq!(reply, PieceReply::Missing);

    let first = list.entries()[0].hash();
    let piece = store.get(first).await.unwrap().unwrap();
    store
        .put_piece_for(doc_id, root, first, &piece)
        .await
        .unwrap();
    let reply = h
        .server
        .answer(&peer(), request(doc_id, &created, head))
        .await;
    let expected = storage::stores::piece_range::ValueRange::new(store.clone(), list.clone())
        .read(0, 10)
        .await
        .unwrap();
    assert_eq!(reply, PieceReply::Bytes(expected));
    let last = list.total_len() - 1;
    let tail = Want::Stored {
        start: last,
        end: last + 1,
    };
    let reply = h
        .server
        .answer(&peer(), request(doc_id, &created, tail))
        .await;
    assert_eq!(reply, PieceReply::Missing);

    let empty = Want::Stored { start: 5, end: 5 };
    let reply = h
        .server
        .answer(&peer(), request(doc_id, &created, empty))
        .await;
    assert_eq!(
        reply,
        PieceReply::BadRange {
            size: list.total_len()
        }
    );
}

#[nuclei::test]
async fn a_node_that_is_still_starting_does_not_refuse() {
    let (db, _) = node(SDL).await;
    let created = create_recording(&db, "talk", &bytes(LARGE)).await;
    let server = PieceServer::new(
        db.clone(),
        DbBlockClassifier::new_arc(Arc::clone(&db)),
        Arc::new(LateBoundServeAcp::new()),
        Arc::new(OnceCell::new()),
        Arc::new(OnceCell::new()),
        Arc::new(OnceCell::new()),
    );

    let reply = server
        .answer(
            &peer(),
            request(created.doc_id.as_str(), &created, Want::List),
        )
        .await;
    assert_eq!(reply, PieceReply::Missing);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.peer_read_validator.piece")]
async fn nothing_is_served_before_the_node_knows_the_apps_check() {
    let check: LatePeerReads = Arc::new(OnceCell::new());
    let h = harness_late(SDL, Some(OWNER), None, Arc::clone(&check)).await;
    let created = create_recording(&h.db, "talk", &bytes(LARGE)).await;
    let doc_id = created.doc_id.as_str();
    h.gate.allow(doc_id).await;

    let early = h
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    assert_eq!(early, PieceReply::Missing);

    assert!(check.set(None).is_ok());
    let served = h
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    assert!(matches!(served, PieceReply::Bytes(_)), "got {served:?}");
}

#[nuclei::test]
async fn a_full_replicator_is_served_without_an_identity_and_a_filtered_one_is_not() {
    let probe = node(SDL).await.0;
    let collection = collection_id(&probe).await;
    let data = bytes(LARGE);

    let full = harness(
        None,
        Some(ReplicatorInfo::new(PEER, vec![collection.clone()]).unwrap()),
    )
    .await;
    let created = create_recording(&full.db, "talk", &data).await;
    let doc_id = created.doc_id.as_str();
    let reply = full
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    assert!(matches!(reply, PieceReply::Bytes(_)), "got {reply:?}");
    assert!(
        full.gate.asked().await.is_empty(),
        "a full replicator needs no gate"
    );

    let mut filters = ReplicationFilters::new();
    filters.insert(
        collection.clone(),
        ReplicationFilter::Acp {
            relation: "reader".to_string(),
        },
    );
    let filtered = harness(
        Some(OWNER),
        Some(ReplicatorInfo::new_with_filters(PEER, vec![collection], filters).unwrap()),
    )
    .await;
    let created = create_recording(&filtered.db, "talk", &data).await;
    let doc_id = created.doc_id.as_str();
    let denied = filtered
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    assert_eq!(denied, refused_text(doc_id));
    assert_eq!(filtered.gate.asked().await.len(), 1);

    filtered.gate.allow(doc_id).await;
    let allowed = filtered
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    assert!(matches!(allowed, PieceReply::Bytes(_)), "got {allowed:?}");
}

#[nuclei::test]
#[mantra_macros::req_test("defra.peer_read_validator.piece")]
async fn the_app_may_refuse_a_full_replicator() {
    let probe = node(SDL).await.0;
    let collection = collection_id(&probe).await;
    let app = Arc::new(AppGate::default());
    let full = harness_asking(
        SDL,
        None,
        Some(ReplicatorInfo::new(PEER, vec![collection.clone()]).unwrap()),
        Some(app.clone()),
    )
    .await;
    let created = create_recording(&full.db, "talk", &bytes(LARGE)).await;
    let doc_id = created.doc_id.as_str();

    app.refuse(true);
    let reply = full
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    assert_eq!(reply, refused_text(doc_id));

    app.refuse(false);
    let reply = full
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    assert!(matches!(reply, PieceReply::Bytes(_)), "got {reply:?}");

    app.refuse(true);
    let reply = full
        .server
        .answer(
            &peer(),
            request(
                doc_id,
                &created,
                Want::Stored {
                    start: 0,
                    end: 1024,
                },
            ),
        )
        .await;
    assert_eq!(reply, refused_text(doc_id));

    let asked = (PEER.to_string(), collection, Some(doc_id.to_string()));
    assert_eq!(app.asked().await, vec![asked.clone(), asked.clone(), asked]);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.peer_read_validator.piece")]
async fn the_app_grants_nothing_the_node_refuses() {
    let app = Arc::new(AppGate::default());
    let h = harness_asking(SDL, Some(OWNER), None, Some(app.clone())).await;
    let created = create_recording(&h.db, "talk", &bytes(LARGE)).await;
    let doc_id = created.doc_id.as_str();

    let reply = h
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    assert_eq!(reply, refused_text(doc_id));
    assert!(app.asked().await.is_empty(), "the app was asked");
}

#[nuclei::test]
async fn an_inline_value_is_missing_and_bad_ranges_are_refused() {
    let h = reader_harness().await;
    let inline = create_recording(&h.db, "short", &bytes(1024)).await;
    h.gate.allow(&inline.doc_id).await;
    let peer = peer();
    let reply = h
        .server
        .answer(&peer, request(&inline.doc_id, &inline, Want::List))
        .await;
    assert_eq!(reply, PieceReply::Missing);

    let created = create_recording(&h.db, "talk", &bytes(LARGE)).await;
    let doc_id = created.doc_id.as_str();
    h.gate.allow(doc_id).await;
    let size = LARGE as u64;
    let bad = [
        (1000u64, 1000u64),
        (5000, 1000),
        (0, size + 1),
        (0, CAP as u64 + 1),
        (size, size + 1),
    ];
    for (start, end) in bad {
        let reply = h
            .server
            .answer(
                &peer,
                request(doc_id, &created, Want::Stored { start, end }),
            )
            .await;
        assert_eq!(
            reply,
            PieceReply::BadRange { size },
            "the range {start}..{end} is refused"
        );
    }
}

#[test]
fn each_message_survives_a_round_trip_and_garbage_is_refused() {
    let block = defra_core::block::generate_cid_from_bytes(b"block").unwrap();
    for want in [
        Want::List,
        Want::Stored {
            start: 7,
            end: 4096,
        },
    ] {
        let request = PieceRequest::new("doc-1", block, block, want);
        let bytes = request.encode().unwrap();
        assert_eq!(PieceRequest::decode(&bytes).unwrap(), request);
        assert!(PieceRequest::decode(&[0xff; 8]).is_err());
    }
    for reply in [
        PieceReply::Bytes(vec![0, 1, 2, 250]),
        PieceReply::Refused("document not found or not authorized: doc-1".to_string()),
        PieceReply::Missing,
        PieceReply::BadRange { size: 200 * 1024 },
    ] {
        let bytes = reply.encode().unwrap();
        assert_eq!(PieceReply::decode(&bytes).unwrap(), reply);
        assert!(PieceReply::decode(&[0xff; 8]).is_err());
    }
}

fn encrypted_doc() -> RequestContext {
    RequestContext::default().with_encryption(Some(EncryptionConfig {
        encrypt_doc: true,
        encrypt_fields: Vec::new(),
    }))
}

/// The value of an encrypted audio field block.
async fn opened(db: &Arc<DB>, block: cid::Cid) -> BlobValue {
    let data = stored_block(db, &block).await;
    let parsed = defra_core::Block::from_dag_cbor(&data).unwrap();
    let enc = parsed.encryption.expect("the field block is encrypted");
    let held = stored_block(db, &enc).await;
    let key = defra_core::Encryption::from_dag_cbor(&held).unwrap().key;
    let CrdtDelta::Lww(delta) = parsed.delta else {
        panic!("the audio block is a field register");
    };
    let plain = crypto::encryption::aes::decrypt_aes(None, &delta.data, &key, &[]).unwrap();
    BlobValue::from_cbor(&plain).unwrap()
}

#[nuclei::test]
async fn an_encrypted_value_is_served_as_its_stored_bytes_only() {
    let h = harness(Some(OWNER), None).await;
    let plain = bytes(LARGE);
    let created = create_as(&h.db, SDL, "audio", &encrypted_doc(), "talk", &plain).await;
    let doc_id = created.doc_id.as_str();
    h.gate.allow(doc_id).await;
    let peer = peer();

    let reply = h
        .server
        .answer(&peer, request(doc_id, &created, Want::List))
        .await;
    let PieceReply::Bytes(list_bytes) = reply else {
        panic!("the reader is served the list, got {reply:?}");
    };

    let sealed = sealed_len(LARGE as u64);
    let mut joined = Vec::new();
    let mut start = 0u64;
    while start < sealed {
        let end = (start + RANGE).min(sealed);
        let reply = h
            .server
            .answer(
                &peer,
                request(doc_id, &created, Want::Stored { start, end }),
            )
            .await;
        let PieceReply::Bytes(chunk) = reply else {
            panic!("the range {start}..{end} is served, got {reply:?}");
        };
        assert_eq!(chunk.len() as u64, end - start);
        joined.extend_from_slice(&chunk);
        start = end;
    }
    assert_eq!(joined.len() as u64, sealed);
    assert!(
        !joined.windows(64).any(|part| part == &plain[1000..1064]),
        "the served bytes hold no plain window"
    );

    let value = opened(&h.db, created.audio_block).await;
    let root = value.pieces_root().expect("the value names its list");
    let list = h.db.piece_store().require_list(root).await.unwrap();
    assert_eq!(list_bytes, list.encode());
    assert_eq!(list.total_len(), sealed);
    let key = value.sealed_key().expect("the value carries its key");
    let mut opened = Vec::new();
    for (number, block) in joined.chunks(BLOCK as usize).enumerate() {
        let number = (number as u64).to_be_bytes();
        let part = crypto::encryption::aes::decrypt_aes(None, block, key.as_bytes(), &number);
        opened.extend(part.expect("the value's key opens each served block"));
    }
    assert_eq!(opened, plain);
}

#[nuclei::test]
async fn a_peer_without_access_to_an_encrypted_value_gets_the_same_refusal() {
    let h = harness(Some(OWNER), None).await;
    let created = create_as(&h.db, SDL, "audio", &encrypted_doc(), "talk", &bytes(LARGE)).await;
    let doc_id = created.doc_id.as_str();

    let denied = h
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    assert_eq!(denied, refused_text(doc_id));
}

#[nuclei::test]
async fn an_encrypted_value_is_served_by_a_node_that_cannot_open_it() {
    let h = harness(Some(OWNER), None).await;
    let created = create_as(&h.db, SDL, "audio", &encrypted_doc(), "talk", &bytes(LARGE)).await;
    let doc_id = created.doc_id.as_str();
    h.gate.allow(doc_id).await;

    let block = stored_block(&h.db, &created.audio_block).await;
    let parsed = defra_core::Block::from_dag_cbor(&block).unwrap();
    let enc = parsed.encryption.expect("the field block is encrypted");
    let txn = h.db.new_txn(false).await.unwrap();
    txn.blockstore()
        .unwrap()
        .delete(&enc.to_bytes())
        .await
        .unwrap();
    txn.commit().await.unwrap();

    let reply = h
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;
    assert!(matches!(reply, PieceReply::Bytes(_)), "got {reply:?}");
}

#[nuclei::test]
async fn an_immutable_value_is_served_and_a_list_its_commit_never_named_is_not() {
    const IMMUTABLE_SDL: &str = "type Recording { title: String audio: Blob @immutable }";
    let h = harness_with(IMMUTABLE_SDL, Some(OWNER), None).await;
    let created = create_as(
        &h.db,
        IMMUTABLE_SDL,
        "_immutable",
        &RequestContext::ambient(),
        "talk",
        &bytes(LARGE),
    )
    .await;
    let doc_id = created.doc_id.as_str();
    h.gate.allow(doc_id).await;
    let peer = peer();

    let audio = h
        .server
        .answer(&peer, request(doc_id, &created, Want::List))
        .await;
    assert!(matches!(audio, PieceReply::Bytes(_)), "got {audio:?}");

    let never = h
        .server
        .answer(
            &peer,
            PieceRequest::new(
                doc_id,
                created.audio_block,
                ListRoot::of(b"never a list").to_cid(),
                Want::List,
            ),
        )
        .await;
    assert_eq!(never, PieceReply::Missing);
}

#[nuclei::test]
async fn a_failed_block_read_answers_missing_and_not_a_refusal() {
    let h = reader_harness().await;
    let created = create_recording(&h.db, "talk", &bytes(LARGE)).await;
    let doc_id = created.doc_id.as_str();
    h.gate.allow(doc_id).await;
    h.db.close().await.unwrap();

    let reply = h
        .server
        .answer(&peer(), request(doc_id, &created, Want::List))
        .await;

    assert_eq!(reply, PieceReply::Missing);
}
