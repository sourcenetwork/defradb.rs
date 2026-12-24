//! A peer's chunk of a document under a policy waits until its parent counts
//! on the receiver, whichever of the chunk, the parent's first block and its
//! create arrives last, and follows its parent once merged.

use std::sync::Arc;

use async_trait::async_trait;
use blockstore::{Blockstore as _, DefraBlockstore};
use cid::Cid;
use db::access::relationships::{ActionBody, SubjectBody, TupleBody};
use db::merge::governance::{RedrivenMerge, RedrivenMergeSink};
use db::merge::merge_handler::{DbMergeHandler, MergeError};
use db::merge::AcpMergeHandler;
use db::{AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher};
use defra_core::block::Block;
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use document::{DocID, Document, NormalValue};
use identity::Did;
use kovan::Atom;
use query::mutator::{CreateResult, DerivedWrite, DocMutator};
use query::{QueryExecutor, QueryRequest, QueryRunner};
use regolith::sync::Notify;
use serde_json::Value;
use storage::RegolithStore;

use super::policy_store::signed_by;
use super::relationships::{did, node_defining, op, Node};

const ARTICLE: &str = r#"type Article @policy(id: "{policy}", resource: "doc") {
    body: String @chunk(maxChars: 64)
}"#;
const CHUNKS: &str = "Article__body_chunk";
const FIRST: &str = "The first paragraph of the story.";
const SECOND: &str = "The second paragraph of the story.";
const ADDED: &str = "An opening paragraph the writer added.";
const WAITS: &str = "the chunk's parent does not count here yet";

type Blocks = DefraBlockstore<RegolithStore>;
type Handler = DbMergeHandler<RegolithStore, Blocks>;

/// Stands in for the replication layer: told of each composite a re-drive
/// merged.
#[derive(Default)]
struct Forwarded {
    cids: Atom<Vec<Cid>>,
    changed: Notify,
}

#[async_trait]
impl RedrivenMergeSink for Forwarded {
    async fn forward(&self, merged: RedrivenMerge) {
        self.cids.rcu(|cids| {
            let mut next = cids.clone();
            next.push(merged.cid);
            next
        });
        self.changed.notify_one();
    }
}

/// A node that receives blocks as replication hands them over, with the
/// document ACP hook a node installs.
struct Peer {
    node: Node,
    blockstore: Arc<Blocks>,
    handler: Arc<Handler>,
    forwarded: Arc<Forwarded>,
}

async fn author() -> Node {
    node_defining(db::DbOptions::default(), ARTICLE).await
}

async fn peer() -> Peer {
    peer_of(node_defining(db::DbOptions::default(), ARTICLE).await, true)
}

/// A peer of `node`, whose merge handler has the document ACP hook a node
/// installs when `hooked`, and no hook otherwise.
fn peer_of(node: Node, hooked: bool) -> Peer {
    let blockstore = Arc::new(DefraBlockstore::new(node.store.clone(), false));
    let handler = Arc::new(DbMergeHandler::new(node.db.clone(), blockstore.clone()));
    if hooked {
        drop(AcpMergeHandler::new(handler.clone()).with_document_acp(node.acp.clone()));
    }
    handler.install_local_commit_release();
    let forwarded = Arc::new(Forwarded::default());
    handler.set_redriven_merge_sink(forwarded.clone());
    Peer {
        node,
        blockstore,
        handler,
        forwarded,
    }
}

fn article(node: &Node, body: &str) -> Document {
    let collection = node.db.get_collection("Article").unwrap().unwrap();
    let mut doc = Document::new(collection.schema_arc());
    doc.set("body", NormalValue::String(body.into())).unwrap();
    doc
}

/// The owner's (key 1's) article of `FIRST` and `SECOND` on `author`.
async fn written(author: &Node) -> CreateResult {
    let created = AutoCommitMutator::new(author.db.clone())
        .create_as(
            &signed_by(1),
            "Article",
            article(author, &format!("{FIRST}\n\n{SECOND}")),
        )
        .await
        .unwrap();
    assert_eq!(created.derived.len(), 2, "one chunk per paragraph");
    created
}

fn reader() -> Did {
    Did::new(did(1)).unwrap()
}

impl Peer {
    /// Copy the composite `cid` of `author`, its field blocks and their
    /// signatures here, and merge it as a peer's block of `doc_id` in
    /// `collection_id`.
    async fn take(
        &self,
        author: &Node,
        cid: &Cid,
        doc_id: &str,
        collection_id: &str,
    ) -> MergeOutcome {
        self.try_take(author, cid, doc_id, collection_id)
            .await
            .unwrap()
    }

    /// [`Self::take`], returning the merge's error instead of failing on it.
    async fn try_take(
        &self,
        author: &Node,
        cid: &Cid,
        doc_id: &str,
        collection_id: &str,
    ) -> Result<MergeOutcome, MergeError> {
        let source = DefraBlockstore::new(author.store.clone(), false);
        let bytes = source.get(cid).await.unwrap().unwrap();
        let block = Block::from_dag_cbor(&bytes).unwrap();
        let mut copies: Vec<Cid> = block.signature.into_iter().collect();
        for link in block.links.iter().flatten() {
            let data = source.get(&link.link).await.unwrap().unwrap();
            copies.extend(Block::from_dag_cbor(&data).unwrap().signature);
            self.blockstore.put(&link.link, &data).await.unwrap();
        }
        for copy in copies {
            let data = source.get(&copy).await.unwrap().unwrap();
            self.blockstore.put(&copy, &data).await.unwrap();
        }
        self.blockstore.put(cid, &bytes).await.unwrap();
        self.handler
            .handle_block(
                cid,
                &bytes,
                BlockMetadata::normal(doc_id, collection_id, "", Some("author"), false),
            )
            .await
    }

    async fn take_chunk(&self, author: &Node, chunk: &DerivedWrite) -> MergeOutcome {
        self.take(
            author,
            &chunk.commit_cid,
            &chunk.doc_id.to_string(),
            &chunk.collection_id,
        )
        .await
    }

    async fn take_article(&self, author: &Node, cid: &Cid, doc_id: &DocID) -> MergeOutcome {
        let collection = author.db.get_collection("Article").unwrap().unwrap();
        self.take(author, cid, &doc_id.to_string(), collection.collection_id())
            .await
    }

    /// Take in what `author`'s relationship log holds beyond this node's
    /// heads, release what it stored as the exchange does, and judge what
    /// it owes.
    async fn take_log(&self, author: &Node) {
        let heads = self
            .node
            .db
            .policy_log_heads(&self.node.policy)
            .await
            .unwrap();
        let bundle = author
            .db
            .policy_bundle(&author.policy, &heads)
            .await
            .unwrap()
            .unwrap();
        let received = self.node.db.receive_policy_bundle(bundle).await.unwrap();
        assert!(received.rejected.is_empty(), "{received:?}");
        self.handler
            .release_access(&received.operations_stored, &received.created, &[])
            .await;
        self.node.db.drain_document_judgements().await.unwrap();
    }

    /// Wait until a re-drive merged every one of `cids`.
    async fn merged_later(&self, cids: &[Cid]) {
        workers::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let changed = self.forwarded.changed.notified();
                let forwarded = self.forwarded.cids.load_clone();
                if cids.iter().all(|cid| forwarded.contains(cid)) {
                    return;
                }
                changed.await;
            }
        })
        .await
        .expect("the waiting blocks were never merged");
    }

    async fn run(&self, query: &str) -> Value {
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(self.node.db.clone()),
            DbCollectionProvider::new_arc(self.node.db.clone()),
            Arc::new(DbTransactionRegistry::new(self.node.db.clone())),
        )
        .with_mutator(Arc::new(AutoCommitMutator::new(self.node.db.clone())))
        .with_acp(self.node.acp.clone());
        let mut request = QueryRequest::new(query);
        request.identity = Some(reader());
        let response = runner.execute(request).await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        response.data.unwrap()
    }

    /// The texts of the chunks the owner is shown, sorted.
    async fn chunk_texts(&self) -> Vec<String> {
        let data = self.run(&format!("{{ {CHUNKS} {{ text }} }}")).await;
        let mut texts: Vec<String> = data[CHUNKS]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["text"].as_str().unwrap().to_owned())
            .collect();
        texts.sort();
        texts
    }

    /// The bodies of the articles the owner is shown.
    async fn bodies(&self) -> Vec<String> {
        let data = self.run("{ Article { body } }").await;
        data["Article"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["body"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Whether the chunk collection stores `chunk`, shown or not.
    async fn stores(&self, chunk: &DocID) -> bool {
        let collection = self.node.db.get_collection(CHUNKS).unwrap().unwrap();
        let txn = self.node.db.new_txn(true).await.unwrap();
        let doc = collection
            .get_by_doc_id(
                &txn.datastore().unwrap(),
                &txn.systemstore().unwrap(),
                chunk,
            )
            .await
            .unwrap();
        txn.force_discard().unwrap();
        doc.is_some()
    }
}

fn sorted(texts: &[&str]) -> Vec<String> {
    let mut texts: Vec<String> = texts.iter().map(|text| (*text).to_owned()).collect();
    texts.sort();
    texts
}

fn assert_waits(outcome: &MergeOutcome) {
    assert!(
        matches!(
            outcome,
            MergeOutcome::Skipped { terminal: false, reason } if reason == WAITS
        ),
        "{outcome:?}"
    );
}

/// The chunks arrive first, then the parent's first block, whose create the
/// receiver does not hold, then the log. Only the later judgement of the
/// parent makes it count, and its commit merges the chunks.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.chunks")]
fn a_chunk_that_arrives_first_waits_until_its_parent_is_judged_later() {
    workers::block_on(async {
        let author = author().await;
        let created = written(&author).await;
        let peer = peer().await;
        let waits = peer.node.db.access_waits();

        for chunk in &created.derived {
            assert_waits(&peer.take_chunk(&author, chunk).await);
        }
        assert_eq!(peer.node.db.access_waits(), waits + 2);
        let first = created.commit_cid.unwrap();
        assert!(peer
            .take_article(&author, &first, &created.doc_id)
            .await
            .is_merged());
        assert!(peer.bodies().await.is_empty(), "its create is not held");
        assert!(peer.chunk_texts().await.is_empty());
        assert_eq!(peer.handler.deferred_composites(), 2);

        peer.take_log(&author).await;
        let chunks: Vec<Cid> = created.derived.iter().map(|c| c.commit_cid).collect();
        peer.merged_later(&chunks).await;
        assert_eq!(peer.bodies().await, [format!("{FIRST}\n\n{SECOND}")]);
        assert_eq!(
            peer.chunk_texts().await,
            sorted(&[&format!("{FIRST}\n\n"), SECOND])
        );
        assert_eq!(peer.handler.deferred_composites(), 0);
    })
    .unwrap()
}

/// The chunks arrive first, then the log, then the parent's first block:
/// the block's own judgement makes the parent count and merges the chunks.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.chunks")]
fn a_chunk_that_arrives_first_waits_until_its_parents_first_block_merges() {
    workers::block_on(async {
        let author = author().await;
        let created = written(&author).await;
        let peer = peer().await;

        for chunk in &created.derived {
            assert_waits(&peer.take_chunk(&author, chunk).await);
        }
        peer.take_log(&author).await;
        assert!(peer.chunk_texts().await.is_empty(), "no parent is held");
        assert_eq!(peer.handler.deferred_composites(), 2);

        let first = created.commit_cid.unwrap();
        assert!(peer
            .take_article(&author, &first, &created.doc_id)
            .await
            .is_merged());
        let chunks: Vec<Cid> = created.derived.iter().map(|c| c.commit_cid).collect();
        peer.merged_later(&chunks).await;
        assert_eq!(
            peer.chunk_texts().await,
            sorted(&[&format!("{FIRST}\n\n"), SECOND])
        );
    })
    .unwrap()
}

fn admin(doc: &DocID, byte: u8) -> TupleBody {
    TupleBody {
        object: doc.to_string(),
        relation: "admin".to_owned(),
        subject: SubjectBody::Actor(did(byte)),
    }
}

/// A chunk merged while its parent's text used it is hidden once the block
/// that wrote that text stops counting, and stays stored.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.chunks")]
fn a_chunk_follows_its_parent_when_the_parent_stops_counting() {
    workers::block_on(async {
        let author = author().await;
        let created = written(&author).await;
        let doc = created.doc_id.clone();
        let heads = author.db.policy_log_heads(&author.policy).await.unwrap();
        let (granted, grant) = op(&author, 1, ActionBody::Grant(admin(&doc, 2)), &heads);
        author
            .db
            .receive_relationship_operations(&author.policy, vec![grant])
            .await
            .unwrap();
        let mut grown = article(&author, &format!("{ADDED}\n\n{FIRST}\n\n{SECOND}"));
        grown.set_id(doc.clone());
        let updated = AutoCommitMutator::new(author.db.clone())
            .update_as(
                &signed_by(2),
                "Article",
                grown,
                ["body".to_owned()].into_iter().collect(),
            )
            .await
            .unwrap();
        let added: Vec<&DerivedWrite> = updated
            .derived
            .iter()
            .filter(|chunk| chunk.document.is_some())
            .collect();
        assert_eq!(added.len(), 1, "only the opening paragraph is new");
        assert_eq!(updated.derived.len(), 1, "no chunk of the old text goes");

        let peer = peer().await;
        peer.take_log(&author).await;
        let first = created.commit_cid.unwrap();
        assert!(peer.take_article(&author, &first, &doc).await.is_merged());
        assert!(peer
            .take_article(&author, &updated.commit_cid.unwrap(), &doc)
            .await
            .is_merged());
        for chunk in created.derived.iter().chain(added.iter().copied()) {
            assert!(peer.take_chunk(&author, chunk).await.is_merged());
        }
        assert_eq!(
            peer.chunk_texts().await,
            sorted(&[&format!("{ADDED}\n\n"), &format!("{FIRST}\n\n"), SECOND])
        );

        let (_, revoke) = op(&author, 1, ActionBody::Revoke(admin(&doc, 2)), &[granted]);
        author
            .db
            .receive_relationship_operations(&author.policy, vec![revoke])
            .await
            .unwrap();
        peer.take_log(&author).await;
        assert_eq!(peer.bodies().await, [format!("{FIRST}\n\n{SECOND}")]);
        assert_eq!(
            peer.chunk_texts().await,
            sorted(&[&format!("{FIRST}\n\n"), SECOND])
        );
        assert!(
            peer.stores(&added[0].doc_id).await,
            "it is hidden, not gone"
        );
    })
    .unwrap()
}

/// A writer's chunk arrives before the grant that lets the writer update the
/// parent: it waits, and is merged once the grant arrives and the writer's
/// block counts.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.chunks")]
fn a_writers_chunk_waits_until_the_grant_that_lets_its_signer_write_arrives() {
    workers::block_on(async {
        let author = author().await;
        let created = written(&author).await;
        let doc = created.doc_id.clone();
        let peer = peer().await;
        peer.take_log(&author).await;
        let first = created.commit_cid.unwrap();
        assert!(peer.take_article(&author, &first, &doc).await.is_merged());
        for chunk in &created.derived {
            assert!(peer.take_chunk(&author, chunk).await.is_merged());
        }

        let heads = author.db.policy_log_heads(&author.policy).await.unwrap();
        let (_, grant) = op(&author, 1, ActionBody::Grant(admin(&doc, 2)), &heads);
        author
            .db
            .receive_relationship_operations(&author.policy, vec![grant])
            .await
            .unwrap();
        let mut grown = article(&author, &format!("{ADDED}\n\n{FIRST}\n\n{SECOND}"));
        grown.set_id(doc.clone());
        let updated = AutoCommitMutator::new(author.db.clone())
            .update_as(
                &signed_by(2),
                "Article",
                grown,
                ["body".to_owned()].into_iter().collect(),
            )
            .await
            .unwrap();
        let added = &updated.derived[0];
        let waiting = peer.take_chunk(&author, added).await;
        assert!(
            matches!(
                &waiting,
                MergeOutcome::Skipped { terminal: false, reason }
                    if reason == "the chunk's signer may not update its parent here yet"
            ),
            "{waiting:?}"
        );
        let update = updated.commit_cid.unwrap();
        assert!(!peer.take_article(&author, &update, &doc).await.is_merged());

        peer.take_log(&author).await;
        peer.merged_later(&[added.commit_cid]).await;
        assert_eq!(
            peer.chunk_texts().await,
            sorted(&[&format!("{ADDED}\n\n"), &format!("{FIRST}\n\n"), SECOND])
        );
    })
    .unwrap()
}

/// Under a policy no chunk is deleted. A writer replaces the article's
/// second paragraph: the writing node makes the new paragraph's chunk and
/// deletes none, and a peer that takes everything in deletes none either.
/// Once the owner revokes the writer, the body is both original paragraphs
/// again on both nodes, and both their chunks are shown, the second with its
/// first `_docID`.
#[test]
#[mantra_macros::req_test("defra.chunk.replicate.protected_kept")]
fn no_chunk_is_deleted_under_a_policy_so_a_revoked_replacement_gives_its_chunk_back() {
    workers::block_on(async {
        const REPLACED: &str = "A second paragraph the writer wrote instead.";
        let writing = peer().await;
        let author = &writing.node;
        let created = written(author).await;
        let doc = created.doc_id.clone();
        let heads = author.db.policy_log_heads(&author.policy).await.unwrap();
        let (granted, grant) = op(author, 1, ActionBody::Grant(admin(&doc, 2)), &heads);
        author
            .db
            .receive_relationship_operations(&author.policy, vec![grant])
            .await
            .unwrap();
        let mut replaced = article(author, &format!("{FIRST}\n\n{REPLACED}"));
        replaced.set_id(doc.clone());
        let updated = AutoCommitMutator::new(author.db.clone())
            .update_as(
                &signed_by(2),
                "Article",
                replaced,
                ["body".to_owned()].into_iter().collect(),
            )
            .await
            .unwrap();
        assert_eq!(updated.derived.len(), 1, "one chunk made, none deleted");
        let second = created
            .derived
            .iter()
            .find(|chunk| {
                chunk
                    .document
                    .as_ref()
                    .is_some_and(|doc| doc.get("text") == Some(&NormalValue::String(SECOND.into())))
            })
            .unwrap()
            .doc_id
            .clone();
        let both = sorted(&[&format!("{FIRST}\n\n"), SECOND]);
        let replacing = sorted(&[&format!("{FIRST}\n\n"), REPLACED]);
        assert_eq!(writing.chunk_texts().await, replacing);
        assert!(writing.stores(&second).await, "kept, hidden");

        let peer = peer().await;
        peer.take_log(author).await;
        for cid in [created.commit_cid.unwrap(), updated.commit_cid.unwrap()] {
            assert!(peer.take_article(author, &cid, &doc).await.is_merged());
        }
        for chunk in created.derived.iter().chain(&updated.derived) {
            let merged = peer.take_chunk(author, chunk).await;
            assert!(merged.is_merged(), "{merged:?}");
        }
        assert_eq!(peer.chunk_texts().await, replacing);

        let (_, revoke) = op(author, 1, ActionBody::Revoke(admin(&doc, 2)), &[granted]);
        author
            .db
            .receive_relationship_operations(&author.policy, vec![revoke])
            .await
            .unwrap();
        author.db.drain_document_judgements().await.unwrap();
        peer.take_log(author).await;
        for node in [&writing, &peer] {
            assert_eq!(node.bodies().await, [format!("{FIRST}\n\n{SECOND}")]);
            assert_eq!(node.chunk_texts().await, both);
            let data = node
                .run(&format!(
                    r#"{{ {CHUNKS}(filter: {{text: {{_eq: "{SECOND}"}}}}) {{ _docID }} }}"#
                ))
                .await;
            assert_eq!(data[CHUNKS][0]["_docID"], second.to_string());
        }
    })
    .unwrap()
}

/// Under a policy the node judges with its relationship log, a chunk's signer
/// is judged in the merge's transaction by the document ACP's merge hook.
/// A merge handler with no hook that joins the transaction cannot judge it,
/// so the chunk is not stored, even though its signer, the owner, may update
/// the parent: the check fails closed instead of letting the chunk through
/// unjudged.
#[test]
fn a_chunk_is_not_stored_when_its_signer_cannot_be_judged_in_the_merge_transaction() {
    workers::block_on(async {
        let author = author().await;
        let created = written(&author).await;
        let peer = peer_of(node_defining(db::DbOptions::default(), ARTICLE).await, false);
        peer.take_log(&author).await;
        let first = created.commit_cid.unwrap();
        assert!(peer
            .take_article(&author, &first, &created.doc_id)
            .await
            .is_merged());
        assert_eq!(peer.bodies().await, [format!("{FIRST}\n\n{SECOND}")]);
        for chunk in &created.derived {
            let refused = peer
                .try_take(&author, &chunk.commit_cid, &chunk.doc_id.to_string(), &chunk.collection_id)
                .await;
            assert!(
                matches!(
                    &refused,
                    Err(MergeError::MergeFailed(reason))
                        if reason.starts_with("the chunk's signer cannot be judged in its merge's transaction")
                ),
                "{refused:?}"
            );
            assert!(!peer.stores(&chunk.doc_id).await, "an unjudged chunk is stored");
        }
        assert!(peer.chunk_texts().await.is_empty());
    })
    .unwrap()
}
