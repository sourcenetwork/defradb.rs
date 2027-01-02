use super::*;
use crate::access::{Asked, PeerReadGate, PeerReadVerdict, ReplyBudget};
use defra_core::{Block, CrdtDelta, LwwDeltaPayload};
use std::time::Duration;

/// A gate that governs the named collections, or all of them, refuses the named
/// documents, answers every other question the same way, and records each
/// question it was asked.
struct TestGate {
    governed: Vec<String>,
    verdict: PeerReadVerdict,
    refused_docs: Vec<String>,
    asked: Atom<Vec<(String, Option<String>)>>,
}

impl TestGate {
    fn governing(governed: &[&str], verdict: PeerReadVerdict) -> Arc<Self> {
        Arc::new(Self {
            governed: governed.iter().map(ToString::to_string).collect(),
            verdict,
            refused_docs: Vec::new(),
            asked: Atom::new(Vec::new()),
        })
    }

    fn refusing_doc(governed: &[&str], doc_id: &str) -> Arc<Self> {
        Self::refusing_docs(governed, &[doc_id])
    }

    fn refusing_docs(governed: &[&str], doc_ids: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            governed: governed.iter().map(ToString::to_string).collect(),
            verdict: PeerReadVerdict::Allowed,
            refused_docs: doc_ids.iter().map(ToString::to_string).collect(),
            asked: Atom::new(Vec::new()),
        })
    }

    /// Every `(collection_id, doc_id)` this gate was asked about, in order.
    fn asked(&self) -> Vec<(String, Option<String>)> {
        self.asked.load_clone()
    }
}

#[async_trait]
impl PeerReadGate for TestGate {
    async fn governs(&self, collection_id: &str) -> bool {
        self.governed.is_empty() || self.governed.iter().any(|id| id == collection_id)
    }

    async fn decide(
        &self,
        _peer_id: &str,
        collection_id: &str,
        doc_id: Option<&str>,
        _budget: &ReplyBudget,
    ) -> PeerReadVerdict {
        self.asked.rcu(|asked| {
            let mut asked = asked.clone();
            asked.push((collection_id.to_string(), doc_id.map(str::to_string)));
            asked
        });
        if !self.governs(collection_id).await {
            return PeerReadVerdict::Ungoverned;
        }
        if doc_id.is_some_and(|id| self.refused_docs.iter().any(|refused| refused == id)) {
            return PeerReadVerdict::Refused;
        }
        self.verdict
    }
}

/// Classifies a block as data of a collection, owned by the documents the
/// table names for the field the block holds.
struct FieldOwners(Vec<(String, String, Vec<String>)>);

impl FieldOwners {
    fn new(entries: &[(&str, &str, &[&str])]) -> Arc<Self> {
        Arc::new(Self(
            entries
                .iter()
                .map(|(field, collection_id, doc_ids)| {
                    (
                        (*field).to_string(),
                        (*collection_id).to_string(),
                        doc_ids.iter().map(|id| (*id).to_string()).collect(),
                    )
                })
                .collect(),
        ))
    }
}

#[async_trait]
impl BlockClassifier for FieldOwners {
    async fn classify(&self, _cid: &Cid, data: &[u8]) -> BlockClass {
        let Ok(block) = Block::from_dag_cbor(data) else {
            return BlockClass::Deny;
        };
        let Some(field) = block.delta.field() else {
            return BlockClass::Deny;
        };
        match self
            .0
            .iter()
            .find(|(name, _, _)| name.as_str() == field.field_name)
        {
            Some((_, collection_id, doc_ids)) => BlockClass::Data(BlockAcpMeta {
                collection_id: collection_id.clone(),
                is_branchable: false,
                policy: None,
                doc_ids: doc_ids.clone(),
            }),
            None => BlockClass::Deny,
        }
    }
}

/// Heads by document id, and nothing else.
struct DocHeads(Vec<(String, Vec<Cid>)>);

#[async_trait]
impl DocumentHeadProvider for DocHeads {
    async fn get_document_heads(&self, doc_id: &str) -> crate::Result<Vec<Cid>> {
        Ok(self
            .0
            .iter()
            .find(|(id, _)| id == doc_id)
            .map(|(_, heads)| heads.clone())
            .unwrap_or_default())
    }

    async fn get_collection_heads(&self, _collection_id: &str) -> crate::Result<Vec<Cid>> {
        Ok(Vec::new())
    }
}

async fn coordinator_with(
    blockstore: Arc<DefraBlockstore>,
    transport: NoopTransport,
    access_mode: AccessMode,
    heads: Arc<dyn DocumentHeadProvider>,
    gate: Arc<dyn PeerReadGate>,
) -> SyncCoordinator {
    coordinator_with_classifier(
        blockstore,
        transport,
        access_mode,
        heads,
        gate,
        Arc::new(crate::access::DefaultBlockClassifier),
    )
    .await
}

async fn coordinator_with_classifier(
    blockstore: Arc<DefraBlockstore>,
    transport: NoopTransport,
    access_mode: AccessMode,
    heads: Arc<dyn DocumentHeadProvider>,
    gate: Arc<dyn PeerReadGate>,
    classifier: Arc<dyn BlockClassifier>,
) -> SyncCoordinator {
    coordinator_with_optional_gate(
        blockstore,
        transport,
        access_mode,
        heads,
        Some(gate),
        classifier,
    )
    .await
}

async fn coordinator_with_optional_gate(
    blockstore: Arc<DefraBlockstore>,
    transport: NoopTransport,
    access_mode: AccessMode,
    heads: Arc<dyn DocumentHeadProvider>,
    gate: Option<Arc<dyn PeerReadGate>>,
    classifier: Arc<dyn BlockClassifier>,
) -> SyncCoordinator {
    let (coordinator, _events) = SyncCoordinator::with_peer_read_gate(
        transport,
        blockstore,
        crate::network::test_network(),
        SyncConfig::default(),
        access_mode,
        Arc::new(ReplicatorRegistry::new()),
        Arc::new(MemoryCollectionStorage::default()),
        heads,
        Arc::new(crate::replicator::EqOnlyFilterMatcher),
        classifier,
        Arc::new(LateBoundServeAcp::new()),
        gate,
    )
    .await
    .unwrap();
    coordinator
}

fn empty_blockstore() -> Arc<DefraBlockstore> {
    Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ))
}

fn field_block(collection_version_id: &str, field_name: &str) -> (Cid, Vec<u8>) {
    let block = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: field_name.into(),
            collection_version_id: collection_version_id.into(),
            priority: 1,
            data: b"served".to_vec(),
        }),
        vec![],
        vec![],
    );
    (block.generate_cid().unwrap(), block.to_dag_cbor().unwrap())
}

fn lww_block(collection_version_id: &str) -> (Cid, Vec<u8>) {
    field_block(collection_version_id, "body")
}

/// A block whose links are `children`, the root of a granted reply.
fn linking_block(children: &[(&str, Cid)]) -> (Cid, Vec<u8>) {
    let block = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: "root".into(),
            collection_version_id: "users-v1".into(),
            priority: 1,
            data: b"served".to_vec(),
        }),
        vec![],
        children
            .iter()
            .map(|(name, cid)| defra_core::DAGLink::new(*name, *cid))
            .collect(),
    );
    (block.generate_cid().unwrap(), block.to_dag_cbor().unwrap())
}

/// Collection heads for any collection asked about.
struct CollectionHeads(Vec<Cid>);

#[async_trait]
impl DocumentHeadProvider for CollectionHeads {
    async fn get_document_heads(&self, _doc_id: &str) -> crate::Result<Vec<Cid>> {
        Ok(Vec::new())
    }

    async fn get_collection_heads(&self, _collection_id: &str) -> crate::Result<Vec<Cid>> {
        Ok(self.0.clone())
    }
}

/// The reply a test asks for: what the peer is trusted with and how much of
/// the reply budget it spends on the gate.
struct CarAsk {
    access_mode: AccessMode,
    granted: bool,
    limit: Option<Duration>,
}

impl CarAsk {
    /// An open peer with no rooted grant and the full reply budget.
    fn open() -> Self {
        Self {
            access_mode: AccessMode::Open,
            granted: false,
            limit: None,
        }
    }
}

/// The oversized notices of the reply to a selective CAR request for `cid`.
async fn car_notices(
    gate: Arc<dyn PeerReadGate>,
    classifier: Arc<dyn BlockClassifier>,
    blockstore: Arc<DefraBlockstore>,
    cid: Cid,
) -> Vec<(Cid, usize)> {
    let transport = NoopTransport::new();
    let coordinator = coordinator_with_classifier(
        blockstore,
        transport.clone(),
        AccessMode::Open,
        Arc::new(DocHeads(Vec::new())),
        gate,
        classifier,
    )
    .await;
    let peer = random_peer_id();
    coordinator
        .handle_transport_event(selective_car_fetch_event(peer, cid, vec![cid]))
        .await
        .unwrap();
    let response = transport.car_responses().last().cloned().unwrap();
    let notices = crate::sync::car::decode_car_oversized(&response).unwrap();
    coordinator.shutdown().await;
    notices
}

/// A block of `collection_version_id` whose value is too large for a CAR reply.
fn oversized_block(collection_version_id: &str) -> (Cid, usize, Vec<u8>) {
    let block = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: "body".into(),
            collection_version_id: collection_version_id.into(),
            priority: 1,
            data: vec![0; crate::sync::car::CAR_MAX_REPLY_BYTES + 1],
        }),
        vec![],
        vec![],
    );
    let data = block.to_dag_cbor().unwrap();
    let size = data.len();
    (block.generate_cid().unwrap(), size, data)
}

/// The CIDs of the blocks a selective CAR request was answered with.
async fn car_reply(
    ask: CarAsk,
    gate: Arc<dyn PeerReadGate>,
    classifier: Arc<dyn BlockClassifier>,
    blockstore: Arc<DefraBlockstore>,
    root: Cid,
    wanted: Vec<Cid>,
) -> Vec<Cid> {
    let CarAsk {
        access_mode,
        granted,
        limit,
    } = ask;
    let transport = NoopTransport::new();
    let mut coordinator = coordinator_with_classifier(
        blockstore,
        transport.clone(),
        access_mode,
        Arc::new(DocHeads(Vec::new())),
        gate,
        classifier,
    )
    .await;
    coordinator.peer_read_reply_limit = limit;
    let peer = random_peer_id();
    let _grant = granted.then(|| {
        coordinator
            .head_hint_car_authority()
            .register(peer.clone(), root)
            .expect("the peer is granted the root")
    });
    coordinator
        .handle_transport_event(selective_car_fetch_event(peer, root, wanted))
        .await
        .unwrap();
    let response = transport.car_responses().last().cloned().unwrap();
    let (_roots, blocks) = crate::sync::car::decode_car(&response).unwrap();
    coordinator.shutdown().await;
    blocks.into_iter().map(|(cid, _)| cid).collect()
}

/// The reply this node sends to a branchable sync request for `users-v1`.
async fn branchable_reply(
    gate: Arc<dyn PeerReadGate>,
    head: Cid,
) -> crate::message::BranchableSyncReply {
    let transport = NoopTransport::new();
    let coordinator = coordinator_with(
        empty_blockstore(),
        transport.clone(),
        AccessMode::Open,
        Arc::new(CollectionHeads(vec![head])),
        gate,
    )
    .await;
    let peer = random_peer_id();
    transport.set_connected_peers(vec![peer.clone()]);
    coordinator
        .handle_transport_event(branchable_sync_event(peer, "users-v1"))
        .await
        .unwrap();
    let reply = transport
        .branchable_replies()
        .pop()
        .expect("a BranchableSync reply was sent");
    coordinator.shutdown().await;
    reply
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.doc_sync")]
async fn doc_sync_hides_a_document_whose_heads_have_no_readable_block() {
    let transport = NoopTransport::new();
    let missing = cid_for(b"a head whose block was never stored here");
    let coordinator = coordinator_with(
        empty_blockstore(),
        transport.clone(),
        AccessMode::Open,
        Arc::new(DocHeads(vec![("doc1".into(), vec![missing])])),
        TestGate::governing(&[], PeerReadVerdict::Allowed),
    )
    .await;

    coordinator
        .handle_transport_event(doc_sync_event(random_peer_id()))
        .await
        .unwrap();

    let replies = transport.doc_sync_replies();
    let reply = replies.last().expect("a DocSync reply was sent");
    assert!(
        reply.results.is_empty(),
        "a document with heads but no readable head block must not be served: {:?}",
        reply.results
    );
    coordinator.shutdown().await;
}

#[nuclei::test(threads = 0)]
async fn a_document_with_no_heads_is_left_alone() {
    let transport = NoopTransport::new();
    let gate = TestGate::governing(&[], PeerReadVerdict::Refused);
    let coordinator = coordinator_with(
        empty_blockstore(),
        transport.clone(),
        AccessMode::Open,
        Arc::new(DocHeads(Vec::new())),
        gate.clone(),
    )
    .await;

    let result = coordinator
        .handle_transport_event(doc_sync_event(random_peer_id()))
        .await;

    assert!(result.is_ok(), "{result:?}");
    assert!(transport
        .doc_sync_replies()
        .last()
        .expect("a DocSync reply was sent")
        .results
        .is_empty());
    assert!(gate.asked().is_empty(), "{:?}", gate.asked());
    coordinator.shutdown().await;
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.doc_sync")]
async fn a_refused_document_gets_the_same_reply_as_one_never_held() {
    let transport = NoopTransport::new();
    let blockstore = empty_blockstore();
    let (head, data) = lww_block("users-v1");
    blockstore.put(&head, &data).await.unwrap();
    let coordinator = coordinator_with(
        blockstore.clone(),
        transport.clone(),
        AccessMode::Open,
        Arc::new(DocHeads(vec![
            ("refused-doc".into(), vec![head]),
            ("served-doc".into(), vec![head]),
        ])),
        TestGate::refusing_doc(&["users-v1"], "refused-doc"),
    )
    .await;
    let peer = random_peer_id();

    let mut replies = Vec::new();
    for doc_id in ["refused-doc", "never-held"] {
        coordinator
            .handle_transport_event(doc_sync_event_with_ids(peer.clone(), vec![doc_id.into()]))
            .await
            .unwrap();
        let reply = transport
            .doc_sync_replies()
            .last()
            .cloned()
            .expect("a DocSync reply was sent");
        replies.push((
            reply
                .results
                .iter()
                .map(|item| (item.doc_id.clone(), item.heads.clone()))
                .collect::<Vec<_>>(),
            reply.snapshot,
            reply.next_after,
            reply.next_followers_only,
            reply.current_after,
            reply.page,
        ));
    }
    assert_eq!(
        replies[0], replies[1],
        "a refused document must read exactly as one this node never held"
    );

    coordinator
        .handle_transport_event(doc_sync_event_with_ids(
            peer,
            vec!["served-doc".into(), "refused-doc".into()],
        ))
        .await
        .unwrap();
    let reply = transport.doc_sync_replies().pop().unwrap();
    let served: Vec<_> = reply
        .results
        .iter()
        .map(|item| item.doc_id.as_str())
        .collect();
    assert_eq!(served, vec!["served-doc"]);
    coordinator.shutdown().await;
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.doc_sync")]
async fn an_allowed_document_with_two_heads_is_served_with_both() {
    let blockstore = empty_blockstore();
    let (free, free_data) = field_block("free-v1", "body");
    let (governed, governed_data) = field_block("users-v1", "title");
    for (cid, data) in [(free, free_data), (governed, governed_data)] {
        blockstore.put(&cid, &data).await.unwrap();
    }
    let gate = TestGate::refusing_doc(&["users-v1"], "doc1");
    let reply =
        doc_sync_reply_over_heads(blockstore, vec![free, governed], Some(gate.clone()), None).await;

    assert_eq!(
        served_docs(&reply),
        vec!["doc1"],
        "the first readable head decides, so an allowed document is served"
    );
    assert_eq!(
        reply.results[0].heads,
        vec![free.to_bytes(), governed.to_bytes()],
        "both of its heads are served"
    );
    let asked = gate.asked();
    assert!(
        !asked.is_empty()
            && asked
                .iter()
                .all(|(collection, doc)| collection == "free-v1"
                    && doc.as_deref() == Some("doc1")),
        "the first readable head decides the document, so the gate is never asked about the second head's collection: {asked:?}"
    );
}

/// A head whose block was never stored here is passed over for the next
/// readable one, so a document whose first head is missing is still served.
#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.doc_sync")]
async fn an_allowed_document_with_a_missing_head_is_served_by_the_readable_one() {
    let blockstore = empty_blockstore();
    let (title, title_data) = field_block("users-v1", "title");
    blockstore.put(&title, &title_data).await.unwrap();
    let missing = cid_for(b"a head whose block was never stored here");
    let reply = doc_sync_reply_over_heads(
        blockstore,
        vec![missing, title],
        Some(TestGate::governing(&["users-v1"], PeerReadVerdict::Allowed)),
        None,
    )
    .await;

    assert_eq!(served_docs(&reply), vec!["doc1"]);
    assert!(reply.results[0].heads.contains(&title.to_bytes()));
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.car")]
async fn a_trusted_peer_is_not_served_a_block_of_a_governed_collection() {
    let transport = NoopTransport::new();
    let blockstore = empty_blockstore();
    let (cid, data) = lww_block("users-v1");
    blockstore.put(&cid, &data).await.unwrap();
    let coordinator = coordinator_with(
        blockstore.clone(),
        transport.clone(),
        AccessMode::Controlled,
        Arc::new(DocHeads(Vec::new())),
        TestGate::governing(&["users-v1"], PeerReadVerdict::Allowed),
    )
    .await;
    let peer = random_peer_id();
    let _grant = coordinator
        .head_hint_car_authority()
        .register(peer.clone(), cid)
        .expect("the peer is granted the root");

    coordinator
        .handle_transport_event(selective_car_fetch_event(peer, cid, vec![cid]))
        .await
        .unwrap();

    let response = transport.car_responses().last().cloned().unwrap();
    let (_roots, blocks) = crate::sync::car::decode_car(&response).unwrap();
    assert!(
        blocks.is_empty(),
        "a governed collection's block must not ride a rooted grant"
    );
    coordinator.shutdown().await;
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.ungoverned")]
async fn a_trusted_peer_is_served_a_block_of_an_ungoverned_collection() {
    let transport = NoopTransport::new();
    let blockstore = empty_blockstore();
    let (cid, data) = lww_block("free-v1");
    blockstore.put(&cid, &data).await.unwrap();
    let coordinator = coordinator_with(
        blockstore.clone(),
        transport.clone(),
        AccessMode::Controlled,
        Arc::new(DocHeads(Vec::new())),
        TestGate::governing(&["users-v1"], PeerReadVerdict::Refused),
    )
    .await;
    let peer = random_peer_id();
    let _grant = coordinator
        .head_hint_car_authority()
        .register(peer.clone(), cid)
        .expect("the peer is granted the root");

    coordinator
        .handle_transport_event(selective_car_fetch_event(peer, cid, vec![cid]))
        .await
        .unwrap();

    let response = transport.car_responses().last().cloned().unwrap();
    let (_roots, blocks) = crate::sync::car::decode_car(&response).unwrap();
    assert_eq!(blocks, vec![(cid, data)]);
    coordinator.shutdown().await;
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.ungoverned")]
async fn a_trusted_peer_still_gets_an_oversized_notice_of_an_ungoverned_collection() {
    let blockstore = empty_blockstore();
    let (cid, size, data) = oversized_block("free-v1");
    blockstore.put(&cid, &data).await.unwrap();

    let notices = car_notices(
        TestGate::governing(&["users-v1"], PeerReadVerdict::Refused),
        Arc::new(PayloadOnlyClassifier {
            collection_id: "users-v1".into(),
        }),
        blockstore,
        cid,
    )
    .await;

    assert_eq!(
        notices,
        vec![(cid, size)],
        "a block of a collection the check does not govern still gets its notice"
    );
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.car")]
async fn a_trusted_peer_gets_no_oversized_notice_of_a_governed_collection() {
    let blockstore = empty_blockstore();
    let (cid, _, data) = oversized_block("users-v1");
    blockstore.put(&cid, &data).await.unwrap();

    let notices = car_notices(
        TestGate::governing(&["users-v1"], PeerReadVerdict::Allowed),
        Arc::new(PayloadOnlyClassifier {
            collection_id: "users-v1".into(),
        }),
        blockstore,
        cid,
    )
    .await;

    assert!(
        notices.is_empty(),
        "a block of a collection the check governs is not advertised once a validator is installed: {notices:?}"
    );
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.car")]
async fn a_rooted_grant_drops_a_refused_documents_block_and_keeps_an_allowed_one() {
    let blockstore = empty_blockstore();
    let (allowed, allowed_data) = field_block("users-v1", "body");
    let (refused, refused_data) = field_block("users-v1", "secret");
    let (root, root_data) = linking_block(&[("body", allowed), ("secret", refused)]);
    for (cid, data) in [
        (allowed, allowed_data),
        (refused, refused_data),
        (root, root_data),
    ] {
        blockstore.put(&cid, &data).await.unwrap();
    }
    let gate = TestGate::refusing_doc(&["users-v1"], "refused-doc");

    let served = car_reply(
        CarAsk {
            access_mode: AccessMode::Controlled,
            granted: true,
            limit: None,
        },
        gate.clone(),
        FieldOwners::new(&[
            ("root", "users-v1", &["allowed-doc"]),
            ("body", "users-v1", &["allowed-doc"]),
            ("secret", "users-v1", &["refused-doc"]),
        ]),
        blockstore,
        root,
        vec![root, allowed, refused],
    )
    .await;

    assert!(
        served.contains(&root) && served.contains(&allowed),
        "the rooted grant serves the root and the allowed document's block: {served:?}"
    );
    assert!(
        !served.contains(&refused),
        "a refused document's block must not ride the rooted grant: {served:?}"
    );
    assert!(
        gate.asked()
            .iter()
            .any(|(collection, doc)| collection == "users-v1"
                && doc.as_deref() == Some("refused-doc"))
    );
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.shared_block")]
async fn a_block_two_documents_share_is_served_while_one_may_receive_it() {
    let blockstore = empty_blockstore();
    let (cid, data) = field_block("users-v1", "body");
    blockstore.put(&cid, &data).await.unwrap();
    let classifier = FieldOwners::new(&[("body", "users-v1", &["allowed-doc", "refused-doc"])]);

    let served = car_reply(
        CarAsk::open(),
        TestGate::refusing_doc(&["users-v1"], "refused-doc"),
        classifier.clone(),
        blockstore.clone(),
        cid,
        vec![cid],
    )
    .await;
    assert_eq!(
        served,
        vec![cid],
        "a block a document the peer may receive shares is served"
    );

    let served = car_reply(
        CarAsk::open(),
        TestGate::refusing_docs(&["users-v1"], &["allowed-doc", "refused-doc"]),
        classifier,
        blockstore,
        cid,
        vec![cid],
    )
    .await;
    assert!(
        served.is_empty(),
        "a block both documents are refused for is dropped: {served:?}"
    );
}

/// A gate that never answers within the reply's budget, counting how many of
/// its questions it was really asked.
struct SilentGate {
    questions: AtomicUsize,
}

impl SilentGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            questions: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl PeerReadGate for SilentGate {
    async fn governs(&self, _collection_id: &str) -> bool {
        true
    }

    async fn decide(
        &self,
        peer_id: &str,
        collection_id: &str,
        doc_id: Option<&str>,
        budget: &ReplyBudget,
    ) -> PeerReadVerdict {
        match budget.ask(peer_id, collection_id, doc_id) {
            Asked::Answered(_) => PeerReadVerdict::Refused,
            Asked::Within(left) => {
                self.questions.fetch_add(1, Ordering::AcqRel);
                let began = crate::rt::time::Instant::now();
                crate::rt::time::sleep(left).await;
                budget.answered(collection_id, doc_id, began.elapsed(), false);
                PeerReadVerdict::Refused
            }
        }
    }
}

/// A gate that governs one collection, takes `takes` per question and allows
/// every document, counting the questions it was really asked.
struct CountingGate {
    takes: Duration,
    governed: &'static str,
    questions: AtomicUsize,
}

impl CountingGate {
    fn new(takes: Duration, governed: &'static str) -> Arc<Self> {
        Arc::new(Self {
            takes,
            governed,
            questions: AtomicUsize::new(0),
        })
    }

    fn questions(&self) -> usize {
        self.questions.load(Ordering::Acquire)
    }
}

#[async_trait]
impl PeerReadGate for CountingGate {
    async fn governs(&self, collection_id: &str) -> bool {
        collection_id == self.governed
    }

    async fn decide(
        &self,
        peer_id: &str,
        collection_id: &str,
        doc_id: Option<&str>,
        budget: &ReplyBudget,
    ) -> PeerReadVerdict {
        if collection_id != self.governed {
            return PeerReadVerdict::Ungoverned;
        }
        match budget.ask(peer_id, collection_id, doc_id) {
            Asked::Answered(allowed) => match allowed {
                true => PeerReadVerdict::Allowed,
                false => PeerReadVerdict::Refused,
            },
            Asked::Within(_left) => {
                self.questions.fetch_add(1, Ordering::AcqRel);
                let began = crate::rt::time::Instant::now();
                crate::rt::time::sleep(self.takes).await;
                budget.answered(collection_id, doc_id, began.elapsed(), true);
                PeerReadVerdict::Allowed
            }
        }
    }
}

/// A gate that allows the parent at once and refuses every other document
/// only once its question has outlasted the reply's budget.
struct SlowFollowers {
    questions: AtomicUsize,
}

impl SlowFollowers {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            questions: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl PeerReadGate for SlowFollowers {
    async fn governs(&self, _collection_id: &str) -> bool {
        true
    }

    async fn decide(
        &self,
        peer_id: &str,
        collection_id: &str,
        doc_id: Option<&str>,
        budget: &ReplyBudget,
    ) -> PeerReadVerdict {
        if doc_id == Some("parent") {
            return PeerReadVerdict::Allowed;
        }
        match budget.ask(peer_id, collection_id, doc_id) {
            Asked::Answered(_) => PeerReadVerdict::Refused,
            Asked::Within(left) => {
                self.questions.fetch_add(1, Ordering::AcqRel);
                let began = crate::rt::time::Instant::now();
                crate::rt::time::sleep(left + Duration::from_millis(1)).await;
                budget.answered(collection_id, doc_id, began.elapsed(), false);
                PeerReadVerdict::Refused
            }
        }
    }
}

/// One reply spends one budget on the gate: a gate that never answers leaves
/// two documents and five documents all refused, and is asked once.
#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.reply_budget")]
async fn one_reply_budget_refuses_every_document_a_silent_gate_is_asked_about() {
    for count in [2_usize, 5] {
        let transport = NoopTransport::new();
        let blockstore = empty_blockstore();
        let (head, data) = lww_block("users-v1");
        blockstore.put(&head, &data).await.unwrap();
        let docs: Vec<(String, Vec<Cid>)> = (0..count)
            .map(|index| (format!("doc-{index}"), vec![head]))
            .collect();
        let gate = SilentGate::new();
        let mut coordinator = coordinator_with(
            blockstore,
            transport.clone(),
            AccessMode::Open,
            Arc::new(DocHeads(docs.clone())),
            gate.clone(),
        )
        .await;
        coordinator.peer_read_reply_limit = Some(Duration::from_millis(50));

        let started = std::time::Instant::now();
        coordinator
            .handle_transport_event(doc_sync_event_with_ids(
                random_peer_id(),
                docs.iter().map(|(id, _)| id.clone()).collect(),
            ))
            .await
            .unwrap();
        let elapsed = started.elapsed();

        let reply = transport
            .doc_sync_replies()
            .last()
            .cloned()
            .expect("a DocSync reply was sent");
        assert!(
            reply.results.is_empty(),
            "{count} documents asked about a gate that never answers are all refused: {:?}",
            served_docs(&reply)
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "the reply ended within the budget, not once per document: {elapsed:?}"
        );
        assert_eq!(
            gate.questions.load(Ordering::Acquire),
            1,
            "the spent budget ends the questions for the rest of the reply"
        );
        coordinator.shutdown().await;
    }
}

/// Each document of one reply is asked about once, and all of them are served
/// while the total of their questions fits in the reply's budget.
#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.reply_budget")]
async fn each_document_of_a_reply_is_asked_about_once() {
    let transport = NoopTransport::new();
    let blockstore = empty_blockstore();
    let (head, data) = lww_block("users-v1");
    blockstore.put(&head, &data).await.unwrap();
    let docs: Vec<(String, Vec<Cid>)> = (0..120)
        .map(|index| (format!("doc-{index}"), vec![head]))
        .collect();
    let gate = CountingGate::new(Duration::from_millis(1), "users-v1");
    let mut coordinator = coordinator_with(
        blockstore,
        transport.clone(),
        AccessMode::Open,
        Arc::new(DocHeads(docs.clone())),
        gate.clone(),
    )
    .await;
    coordinator.peer_read_reply_limit = Some(Duration::from_secs(5));

    coordinator
        .handle_transport_event(doc_sync_event_with_ids(
            random_peer_id(),
            docs.iter().map(|(id, _)| id.clone()).collect(),
        ))
        .await
        .unwrap();

    let reply = transport
        .doc_sync_replies()
        .last()
        .cloned()
        .expect("a DocSync reply was sent");
    assert_eq!(
        served_docs(&reply).len(),
        120,
        "every allowed document is served while the budget lasts"
    );
    assert_eq!(
        gate.questions(),
        120,
        "each document is asked about once in one reply"
    );
    coordinator.shutdown().await;
}

/// A collection the gate does not govern is served even after the reply's
/// budget was spent on a governed document.
#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.reply_budget")]
async fn an_ungoverned_collection_is_served_after_the_budget_is_spent() {
    let transport = NoopTransport::new();
    let blockstore = empty_blockstore();
    let (governed_head, governed_data) = lww_block("users-v1");
    blockstore
        .put(&governed_head, &governed_data)
        .await
        .unwrap();
    let mut free = Vec::new();
    for index in 0..2_usize {
        let (head, data) = field_block("other-v1", &format!("body{index}"));
        blockstore.put(&head, &data).await.unwrap();
        free.push((format!("free-{index}"), vec![head]));
    }
    let mut docs = vec![("governed".to_string(), vec![governed_head])];
    docs.extend(free);
    let gate = CountingGate::new(Duration::from_millis(5), "users-v1");
    let mut coordinator = coordinator_with(
        blockstore,
        transport.clone(),
        AccessMode::Open,
        Arc::new(DocHeads(docs.clone())),
        gate.clone(),
    )
    .await;
    coordinator.peer_read_reply_limit = Some(Duration::from_millis(1));

    coordinator
        .handle_transport_event(doc_sync_event_with_ids(
            random_peer_id(),
            docs.iter().map(|(id, _)| id.clone()).collect(),
        ))
        .await
        .unwrap();

    let reply = transport
        .doc_sync_replies()
        .last()
        .cloned()
        .expect("a DocSync reply was sent");
    assert!(
        served_docs(&reply).contains(&"free-0") && served_docs(&reply).contains(&"free-1"),
        "a collection the gate does not govern is served whatever was spent: {:?}",
        served_docs(&reply)
    );
    assert_eq!(gate.questions(), 1, "only the governed document was asked");
    coordinator.shutdown().await;
}

/// A reply whose budget is spent while it judges which documents follow a
/// parent fails as a whole rather than send a short list.
#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.reply_budget")]
async fn a_budget_spent_on_followers_fails_the_reply() {
    let transport = NoopTransport::new();
    let blockstore = empty_blockstore();
    let (head, data) = lww_block("users-v1");
    blockstore.put(&head, &data).await.unwrap();
    let provider = Arc::new(ParentWithFollowers {
        head,
        followers: vec!["follower-0", "follower-1", "follower-2"],
        unreadable: Vec::new(),
        reads: Atom::new(Vec::new()),
    });
    let gate = SlowFollowers::new();
    let mut coordinator = coordinator_with(
        blockstore,
        transport.clone(),
        AccessMode::Open,
        Arc::clone(&provider) as Arc<dyn DocumentHeadProvider>,
        gate.clone(),
    )
    .await;
    coordinator.peer_read_reply_limit = Some(Duration::from_millis(20));

    let _ = coordinator
        .handle_transport_event(doc_sync_event_with_ids(
            random_peer_id(),
            vec!["parent".into()],
        ))
        .await;

    let reply = transport
        .doc_sync_replies()
        .last()
        .cloned()
        .expect("a DocSync reply was sent");
    assert_eq!(
        reply.err_message.as_deref(),
        Some(crate::error::DOC_SYNC_FAILED_MESSAGE),
        "a reply out of time while judging followers fails instead of listing a few"
    );
    assert!(
        reply.results.is_empty(),
        "no document list goes with the failure: {:?}",
        served_docs(&reply)
    );
    assert_eq!(gate.questions.load(Ordering::Acquire), 1);
    coordinator.shutdown().await;
}

/// The same budget covers a CAR reply: every block of a silent gate is
/// refused, and the gate is asked once.
#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.reply_budget")]
async fn one_reply_budget_refuses_every_car_block_a_silent_gate_is_asked_about() {
    let blockstore = empty_blockstore();
    let mut cids = Vec::new();
    let mut fields = Vec::new();
    for index in 0..3_usize {
        let field = format!("field{index}");
        let doc = format!("doc-{index}");
        let (cid, data) = field_block("users-v1", &field);
        blockstore.put(&cid, &data).await.unwrap();
        cids.push(cid);
        fields.push((field, "users-v1".to_string(), vec![doc]));
    }
    let classifier = Arc::new(FieldOwners(fields));
    let gate = SilentGate::new();

    let started = std::time::Instant::now();
    let served = car_reply(
        CarAsk {
            limit: Some(Duration::from_millis(50)),
            ..CarAsk::open()
        },
        gate.clone(),
        classifier,
        blockstore,
        cids[0],
        cids.clone(),
    )
    .await;
    let elapsed = started.elapsed();

    assert!(
        served.is_empty(),
        "every block of a gate that never answers is refused: {served:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "the reply ended within the budget, not once per block: {elapsed:?}"
    );
    assert_eq!(
        gate.questions.load(Ordering::Acquire),
        1,
        "the spent budget ends the questions for the rest of the reply"
    );
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.collection_commit")]
async fn a_collection_commit_is_asked_with_no_document_and_a_refusal_drops_its_heads() {
    let head = cid_for(b"a branchable collection head");

    let allowed = TestGate::governing(&["users-v1"], PeerReadVerdict::Allowed);
    let reply = branchable_reply(allowed.clone(), head).await;
    let asked = allowed.asked();
    assert!(
        asked
            .iter()
            .any(|(collection, doc)| collection == "users-v1" && doc.is_none()),
        "a collection commit is asked with no document: {asked:?}"
    );
    assert!(asked.iter().all(|(_, doc)| doc.is_none()), "{asked:?}");
    assert_eq!(reply.heads, vec![head.to_bytes()]);

    let refused = TestGate::governing(&["users-v1"], PeerReadVerdict::Refused);
    let reply = branchable_reply(refused.clone(), head).await;
    assert!(refused
        .asked()
        .iter()
        .any(|(collection, doc)| collection == "users-v1" && doc.is_none()));
    assert!(
        reply.heads.is_empty(),
        "a refused collection commit's heads must not be served: {:?}",
        reply.heads
    );
}

/// A parent document, its followers, and every document whose heads were read.
struct ParentWithFollowers {
    head: Cid,
    followers: Vec<&'static str>,
    unreadable: Vec<&'static str>,
    reads: Atom<Vec<String>>,
}

#[async_trait]
impl DocumentHeadProvider for ParentWithFollowers {
    async fn get_document_heads(&self, doc_id: &str) -> crate::Result<Vec<Cid>> {
        self.reads.rcu(|reads| {
            let mut reads = reads.clone();
            reads.push(doc_id.to_string());
            reads
        });
        if self.unreadable.contains(&doc_id) {
            return Err(Error::HeadProvider("follower head lookup failed".into()));
        }
        if doc_id == "parent" || self.followers.contains(&doc_id) {
            return Ok(vec![self.head]);
        }
        Ok(Vec::new())
    }

    async fn get_collection_heads(&self, _collection_id: &str) -> crate::Result<Vec<Cid>> {
        Ok(Vec::new())
    }

    async fn following_doc_ids(&self, doc_id: &str) -> crate::Result<Vec<String>> {
        if doc_id != "parent" {
            return Ok(Vec::new());
        }
        Ok(self
            .followers
            .iter()
            .chain(self.unreadable.iter())
            .map(ToString::to_string)
            .collect())
    }
}

/// The reply to a DocSync request for `doc_ids`, and the head reads it took.
async fn doc_sync_reply_over_ids(
    gate: Option<Arc<dyn PeerReadGate>>,
    followers: Vec<&'static str>,
    unreadable: Vec<&'static str>,
    doc_ids: Vec<&'static str>,
) -> (crate::message::DocSyncReply, Vec<String>) {
    let transport = NoopTransport::new();
    let blockstore = empty_blockstore();
    let (head, data) = lww_block("users-v1");
    blockstore.put(&head, &data).await.unwrap();
    let provider = Arc::new(ParentWithFollowers {
        head,
        followers,
        unreadable,
        reads: Atom::new(Vec::new()),
    });
    let coordinator = coordinator_with_optional_gate(
        blockstore,
        transport.clone(),
        AccessMode::Open,
        Arc::clone(&provider) as Arc<dyn DocumentHeadProvider>,
        gate,
        Arc::new(crate::access::DefaultBlockClassifier),
    )
    .await;
    let _ = coordinator
        .handle_transport_event(doc_sync_event_with_ids(
            random_peer_id(),
            doc_ids.into_iter().map(ToString::to_string).collect(),
        ))
        .await;
    let reply = transport
        .doc_sync_replies()
        .last()
        .cloned()
        .expect("a DocSync reply was sent");
    coordinator.shutdown().await;
    (reply, provider.reads.load_clone())
}

/// The reply to a DocSync request for `parent`, and the head reads it took.
async fn doc_sync_reply_over(
    gate: Option<Arc<dyn PeerReadGate>>,
    followers: Vec<&'static str>,
    unreadable: Vec<&'static str>,
) -> (crate::message::DocSyncReply, Vec<String>) {
    doc_sync_reply_over_ids(gate, followers, unreadable, vec!["parent"]).await
}

/// The DocSync reply for `doc1` over `heads`, and the gate, under a shortened
/// reply budget when `limit` is set.
async fn doc_sync_reply_over_heads(
    blockstore: Arc<DefraBlockstore>,
    heads: Vec<Cid>,
    gate: Option<Arc<dyn PeerReadGate>>,
    limit: Option<Duration>,
) -> crate::message::DocSyncReply {
    let transport = NoopTransport::new();
    let mut coordinator = coordinator_with_optional_gate(
        blockstore,
        transport.clone(),
        AccessMode::Open,
        Arc::new(DocHeads(vec![("doc1".into(), heads)])),
        gate,
        Arc::new(crate::access::DefaultBlockClassifier),
    )
    .await;
    coordinator.peer_read_reply_limit = limit;
    let _ = coordinator
        .handle_transport_event(doc_sync_event(random_peer_id()))
        .await;
    let reply = transport
        .doc_sync_replies()
        .last()
        .cloned()
        .expect("a DocSync reply was sent");
    coordinator.shutdown().await;
    reply
}

fn served_docs(reply: &crate::message::DocSyncReply) -> Vec<&str> {
    reply
        .results
        .iter()
        .map(|item| item.doc_id.as_str())
        .collect()
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.doc_sync")]
async fn an_unreadable_follower_leaves_the_parent_answered_without_a_validator() {
    let (reply, _) = doc_sync_reply_over(None, vec!["good-follower"], vec!["bad-follower"]).await;
    assert!(reply.err_message.is_none(), "{:?}", reply.err_message);
    assert_eq!(served_docs(&reply), vec!["parent", "good-follower"]);
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.doc_sync")]
async fn an_unreadable_follower_leaves_the_parent_answered_with_a_validator() {
    let gate = TestGate::governing(&[], PeerReadVerdict::Allowed);
    let (reply, _) =
        doc_sync_reply_over(Some(gate), vec!["good-follower"], vec!["bad-follower"]).await;
    assert!(reply.err_message.is_none(), "{:?}", reply.err_message);
    assert_eq!(served_docs(&reply), vec!["parent", "good-follower"]);
}

#[nuclei::test(threads = 0)]
#[mantra_macros::req_test("defra.peer_read_validator.doc_sync")]
async fn an_unreadable_document_leaves_the_others_answered_with_a_validator() {
    let gate = TestGate::governing(&[], PeerReadVerdict::Allowed);
    let (reply, _) =
        doc_sync_reply_over_ids(Some(gate), vec!["good"], vec!["bad"], vec!["good", "bad"]).await;
    assert!(reply.err_message.is_none(), "{:?}", reply.err_message);
    assert_eq!(served_docs(&reply), vec!["good"]);
}

#[nuclei::test(threads = 0)]
async fn no_validator_reads_each_head_once_without_expanding() {
    let (_, reads) = doc_sync_reply_over(None, vec!["good-follower"], Vec::new()).await;
    assert_eq!(
        reads,
        vec!["parent", "good-follower"],
        "a head is read once, for its own reply item, not again to expand followers"
    );
}
