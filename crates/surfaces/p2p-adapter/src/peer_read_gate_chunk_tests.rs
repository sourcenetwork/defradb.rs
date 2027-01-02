use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use db::peer_read::{PeerReadRequest, PeerReadValidator};
use document::{Document, NormalValue};
use p2p::access::{PeerReadGate, PeerReadVerdict, ReplyBudget};
use regolith::sync::Atom;
use schema::CollectionVersion;
use storage::RegolithStore;

use super::DbPeerReadGate;

const CHUNKS: &str = "Article__body_chunk";

/// Governs `Article` and answers every question about it the same way.
struct GovernsParent {
    governed: bool,
    allow: bool,
    asked: AtomicUsize,
    docs: Atom<Vec<Option<String>>>,
}

impl GovernsParent {
    fn new(governed: bool, allow: bool) -> Arc<Self> {
        Arc::new(Self {
            governed,
            allow,
            asked: AtomicUsize::new(0),
            docs: Atom::new(Vec::new()),
        })
    }

    /// The document ids this validator was asked about, in order.
    fn docs(&self) -> Vec<Option<String>> {
        self.docs.load_clone()
    }
}

#[async_trait]
impl PeerReadValidator for GovernsParent {
    fn governs(&self, collection: &CollectionVersion) -> bool {
        collection.name == "Article" && self.governed
    }

    async fn may_receive(&self, request: &PeerReadRequest<'_>) -> db::Result<bool> {
        self.asked.fetch_add(1, Ordering::AcqRel);
        let doc_id = request.doc_id.map(str::to_string);
        self.docs.rcu(|docs| {
            let mut docs = docs.clone();
            docs.push(doc_id.clone());
            docs
        });
        assert_eq!(
            request.collection_name, "Article",
            "a chunk is asked about as its parent"
        );
        Ok(self.allow)
    }
}

/// Governs `Article` and allows it after taking `takes` per question,
/// counting the questions.
struct Takes {
    takes: Duration,
    asked: AtomicUsize,
}

impl Takes {
    fn new(takes: Duration) -> Arc<Self> {
        Arc::new(Self {
            takes,
            asked: AtomicUsize::new(0),
        })
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::Acquire)
    }
}

#[async_trait]
impl PeerReadValidator for Takes {
    fn governs(&self, collection: &CollectionVersion) -> bool {
        collection.name == "Article"
    }

    async fn may_receive(&self, _request: &PeerReadRequest<'_>) -> db::Result<bool> {
        self.asked.fetch_add(1, Ordering::AcqRel);
        p2p::rt::time::sleep(self.takes).await;
        Ok(true)
    }
}

async fn chunked_db() -> Arc<db::DB> {
    let db = Arc::new(db::DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(
        &defra_core::RequestContext::ambient(),
        r#"type Article { body: String @chunk(maxChars: 64) }"#,
    )
    .await
    .unwrap();
    db
}

/// Stores the `index`th chunk of `parent` as a merge would, and returns its
/// doc id.
async fn plant_chunk(db: &db::DB, parent: &str, index: usize) -> String {
    let text = format!("t{index}");
    let chunks = db.get_collection(CHUNKS).unwrap().unwrap();
    let mut chunk = Document::new(chunks.schema_arc());
    chunk
        .set("_sourceID", NormalValue::String(parent.into()))
        .unwrap();
    chunk
        .set("text", NormalValue::String(text.clone()))
        .unwrap();
    chunk
        .set(
            "hash",
            NormalValue::String(db::chunk::hash::text_hash(&text)),
        )
        .unwrap();
    let txn = db.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    let short_id = db.next_doc_short_id().await.unwrap();
    let created = db::block::builder::write_document_blocks(
        &txn.blockstore().unwrap(),
        &txn.headstore().unwrap(),
        &chunk,
        chunks.schema(),
        db::block::builder::DocRef::new(chunks.resolved_root_id(), short_id),
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    db::docid::map::set_doc_id_mapping(
        &systemstore,
        chunks.resolved_root_id(),
        short_id,
        &created.doc_id,
    )
    .await
    .unwrap();
    chunk.set_id(document::DocID::from_string(&created.doc_id).unwrap());
    chunks
        .save_with_datastore(&txn.datastore().unwrap(), &chunk, short_id)
        .await
        .unwrap();
    drop(systemstore);
    txn.commit().await.unwrap();
    created.doc_id
}

async fn plant_parent(db: &db::DB, parent: &str) {
    let articles = db.get_collection("Article").unwrap().unwrap();
    let txn = db.new_txn(false).await.unwrap();
    let short_id = db.next_doc_short_id().await.unwrap();
    db::docid::map::set_doc_id_mapping(
        &txn.systemstore().unwrap(),
        articles.resolved_root_id(),
        short_id,
        parent,
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
}

fn chunk_collection_id(db: &db::DB) -> String {
    db.get_collection(CHUNKS)
        .unwrap()
        .unwrap()
        .collection_id()
        .to_string()
}

#[nuclei::test]
#[mantra_macros::req_test("defra.peer_read_validator.chunk")]
async fn a_chunk_is_refused_when_its_parent_collection_refuses() {
    let db = chunked_db().await;
    let validator = GovernsParent::new(true, false);
    db.set_peer_read_validator(validator.clone()).unwrap();
    let parent = document::DocID::new_v0_from_seed("parent").to_string();
    plant_parent(&db, &parent).await;
    let chunk = plant_chunk(&db, &parent, 0).await;
    let gate = DbPeerReadGate::new(Arc::clone(&db));

    assert!(gate.governs(&chunk_collection_id(&db)).await);
    assert_eq!(
        gate.decide(
            "peer",
            &chunk_collection_id(&db),
            Some(&chunk),
            &ReplyBudget::start()
        )
        .await,
        PeerReadVerdict::Refused
    );
    assert_eq!(
        validator.docs(),
        vec![Some(parent.clone())],
        "the parent the chunk names is the document judged"
    );
    assert_eq!(
        gate.decide(
            "peer",
            &chunk_collection_id(&db),
            None,
            &ReplyBudget::start()
        )
        .await,
        PeerReadVerdict::Refused,
        "a chunk collection commit is refused with its parent"
    );
}

#[nuclei::test]
#[mantra_macros::req_test("defra.peer_read_validator.chunk")]
async fn a_chunk_is_allowed_when_its_parent_is_allowed() {
    let db = chunked_db().await;
    let validator = GovernsParent::new(true, true);
    db.set_peer_read_validator(validator.clone()).unwrap();
    let parent = document::DocID::new_v0_from_seed("allowed parent").to_string();
    plant_parent(&db, &parent).await;
    let chunk = plant_chunk(&db, &parent, 0).await;
    let gate = DbPeerReadGate::new(Arc::clone(&db));

    assert_eq!(
        gate.decide(
            "peer",
            &chunk_collection_id(&db),
            Some(&chunk),
            &ReplyBudget::start()
        )
        .await,
        PeerReadVerdict::Allowed
    );
    assert!(validator.asked.load(Ordering::Acquire) > 0);
    assert_eq!(
        validator.docs(),
        vec![Some(parent.clone())],
        "the parent the chunk names is the document judged"
    );
}

#[nuclei::test]
#[mantra_macros::req_test("defra.peer_read_validator.chunk")]
async fn a_chunk_whose_parent_has_not_arrived_is_refused() {
    let db = chunked_db().await;
    db.set_peer_read_validator(GovernsParent::new(true, true))
        .unwrap();
    let parent = document::DocID::new_v0_from_seed("parent not merged").to_string();
    let chunk = plant_chunk(&db, &parent, 0).await;
    let gate = DbPeerReadGate::new(Arc::clone(&db));

    assert_eq!(
        gate.decide(
            "peer",
            &chunk_collection_id(&db),
            Some(&chunk),
            &ReplyBudget::start()
        )
        .await,
        PeerReadVerdict::Refused
    );
}

#[nuclei::test]
#[mantra_macros::req_test("defra.peer_read_validator.chunk")]
async fn a_chunk_of_an_ungoverned_parent_is_not_governed() {
    let db = chunked_db().await;
    db.set_peer_read_validator(GovernsParent::new(false, true))
        .unwrap();
    let parent = document::DocID::new_v0_from_seed("ungoverned parent").to_string();
    plant_parent(&db, &parent).await;
    let chunk = plant_chunk(&db, &parent, 0).await;
    let gate = DbPeerReadGate::new(Arc::clone(&db));

    assert!(!gate.governs(&chunk_collection_id(&db)).await);
    assert_eq!(
        gate.decide(
            "peer",
            &chunk_collection_id(&db),
            Some(&chunk),
            &ReplyBudget::start()
        )
        .await,
        PeerReadVerdict::Ungoverned
    );
}

/// Thirty chunks of one parent cost one question of the reply's budget, and
/// all of them are served while the total fits in its limit.
#[nuclei::test]
#[mantra_macros::req_test("defra.peer_read_validator.reply_budget")]
async fn thirty_chunks_of_one_parent_cost_one_question() {
    let db = chunked_db().await;
    let validator = Takes::new(Duration::from_millis(50));
    db.set_peer_read_validator(validator.clone()).unwrap();
    let parent = document::DocID::new_v0_from_seed("chunked parent").to_string();
    plant_parent(&db, &parent).await;
    let mut chunks = Vec::with_capacity(30);
    for index in 0..30 {
        chunks.push(plant_chunk(&db, &parent, index).await);
    }
    let gate = DbPeerReadGate::new(Arc::clone(&db));
    let budget = ReplyBudget::with_limit(Duration::from_millis(400));
    let collection_id = chunk_collection_id(&db);

    for chunk in &chunks {
        assert_eq!(
            gate.decide("peer", &collection_id, Some(chunk), &budget)
                .await,
            PeerReadVerdict::Allowed,
            "a chunk of an allowed parent is served"
        );
    }
    assert_eq!(
        validator.asked(),
        1,
        "the chunks of one document cost one question of the reply's budget"
    );
}

/// The reply's budget counts only the validator's time: its own lookups and a
/// wait spent outside the gate leave a governed document served.
#[nuclei::test]
#[mantra_macros::req_test("defra.peer_read_validator.reply_budget")]
async fn the_gates_own_work_does_not_spend_the_reply() {
    let db = chunked_db().await;
    let validator = Takes::new(Duration::ZERO);
    db.set_peer_read_validator(validator.clone()).unwrap();
    let collection_id = db
        .get_collection("Article")
        .unwrap()
        .unwrap()
        .collection_id()
        .to_string();
    let gate = DbPeerReadGate::new(Arc::clone(&db)).with_limit(Duration::from_millis(200));
    let budget = ReplyBudget::with_limit(Duration::from_millis(200));

    p2p::rt::time::sleep(Duration::from_millis(300)).await;
    for index in 0..50 {
        let doc_id =
            document::DocID::new_v0_from_seed(&format!("governed doc {index}")).to_string();
        assert_eq!(
            gate.decide("peer", &collection_id, Some(&doc_id), &budget)
                .await,
            PeerReadVerdict::Allowed,
            "the node's own work does not spend the reply's budget"
        );
    }
    assert_eq!(validator.asked(), 50, "every document was asked about");
}

#[nuclei::test]
async fn an_unnamed_collection_is_governed_only_when_a_validator_is_installed() {
    let db = chunked_db().await;
    let gate = DbPeerReadGate::new(Arc::clone(&db));
    assert!(!gate.governs("no-such-collection").await);

    db.set_peer_read_validator(GovernsParent::new(true, false))
        .unwrap();
    assert!(gate.governs("no-such-collection").await);
}
