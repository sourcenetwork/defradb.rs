//! The single-write `BroadcastMutator` pushes a filtered replicator the chunks
//! of the parents its filter matches, on create, update and delete.

use std::sync::Arc;

use blockstore::DefraBlockstore;
use db::merge::BroadcastMutator;
use db::DB;
use document::{DocID, Document, NormalValue};
use futures::future::{select, Either};
use p2p::sync::{SyncConfig, SyncCoordinator};
use query::mutator::DocMutator;
use rapidhash::RapidHashSet;
use regolith::sync::Atom;
use storage::RegolithStore;

use super::push_docs_replay::ConnectedPeerTransport;

use super::chunk_filter_support::{public_only_replicator, CHUNKS, PEER, PUBLIC, SDL, SECRET};

const FAILURE_CHANNEL_CAPACITY: usize = 64;
/// The generation the recorder gives every marker it registers.
pub(super) const MARKER_GENERATION: u64 = 1;

type Mutator = BroadcastMutator;

pub(super) struct Node {
    pub(super) db: Arc<DB>,
    pub(super) mutator: Mutator,
    /// The DocIDs a push job was registered for.
    pub(super) pushed: Atom<Vec<String>>,
    pub(super) failures: p2p::sync::PushFailureReceiver,
}

// A node whose only replicator takes public articles, with their chunks.
pub(super) async fn node() -> Node {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    db.set_network(edge::testing::edge());
    db.add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let replicator = public_only_replicator(&db);
    let transport =
        ConnectedPeerTransport::new("sender", PEER).listing_replicators(vec![replicator]);
    let (mut sync, _events) = SyncCoordinator::new(
        transport,
        Arc::new(DefraBlockstore::new(store, true)),
        p2p::network::Network::on(edge::testing::edge()),
        SyncConfig::default(),
    )
    .await
    .unwrap();
    let failures = sync.attach_failure_channel(FAILURE_CHANNEL_CAPACITY);
    Node {
        mutator: BroadcastMutator::new(db.clone(), Arc::new(sync)),
        db,
        pushed: Atom::new(Vec::new()),
        failures,
    }
}

/// Runs `write` while answering the coordinator's marker registrations, and
/// records each DocID it registers a push for.
async fn recording<F, T>(
    failures: &mut p2p::sync::PushFailureReceiver,
    pushed: &Atom<Vec<String>>,
    write: F,
) -> T
where
    F: std::future::Future<Output = T>,
{
    let recorder = async {
        while let Some(mut event) = failures.recv().await {
            let Some(reply) = event.durable_tx.take() else {
                continue;
            };
            let registration = !event.admission_only && !event.acknowledged && !event.create_retry;
            if registration {
                pushed.rcu(|docs| {
                    let mut next = docs.clone();
                    next.push(event.doc_id.clone());
                    next
                });
                let _ = reply.send(Some(MARKER_GENERATION));
            } else {
                let _ = reply.send(event.marker_generation);
            }
        }
    };
    match select(std::pin::pin!(write), std::pin::pin!(recorder)).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => panic!("the failure channel closed during the write"),
    }
}

impl Node {
    pub(super) fn take_pushed(&self) -> RapidHashSet<String> {
        self.pushed.swap(Vec::new()).iter().cloned().collect()
    }

    pub(super) fn article(&self, kind: &str, body: &str) -> Document {
        let schema = self
            .db
            .get_collection("Article")
            .unwrap()
            .unwrap()
            .schema_arc();
        let mut doc = Document::new(schema);
        doc.set("kind", NormalValue::String(kind.into())).unwrap();
        doc.set("body", NormalValue::String(body.into())).unwrap();
        doc
    }
}

impl Node {
    /// The DocIDs of every chunk `parent` ever had, deleted ones too.
    pub(super) async fn chunks_of(&self, parent: &DocID) -> RapidHashSet<String> {
        self.chunks_with(parent, true).await
    }

    async fn live_chunks_of(&self, parent: &DocID) -> RapidHashSet<String> {
        self.chunks_with(parent, false).await
    }

    async fn chunks_with(&self, parent: &DocID, deleted: bool) -> RapidHashSet<String> {
        let chunks = self.db.get_collection(CHUNKS).unwrap().unwrap();
        let txn = self.db.new_txn(true).await.unwrap();
        let docs = chunks
            .get_all_with_datastore_include_deleted(
                &txn.datastore().unwrap(),
                &txn.systemstore().unwrap(),
                deleted,
            )
            .await
            .unwrap();
        txn.force_discard().unwrap();
        docs.into_iter()
            .filter(|(chunk, _)| {
                chunk.get("_sourceID") == Some(&NormalValue::String(parent.to_string()))
            })
            .filter_map(|(chunk, _)| chunk.id().map(|id| id.to_string()))
            .collect()
    }
}

pub(super) fn with_parent(parent: &DocID, chunks: RapidHashSet<String>) -> RapidHashSet<String> {
    let mut docs = chunks;
    docs.insert(parent.to_string());
    docs
}

#[test]
fn a_create_pushes_only_the_chunks_of_a_matching_parent() {
    workers::block_on(async {
        let mut node = node().await;
        let (public, secret) = (
            node.article(PUBLIC, "Open text."),
            node.article(SECRET, "Hidden text."),
        );

        let public = recording(
            &mut node.failures,
            &node.pushed,
            node.mutator.create("Article", public),
        )
        .await
        .unwrap()
        .doc_id;
        recording(
            &mut node.failures,
            &node.pushed,
            node.mutator.create("Article", secret),
        )
        .await
        .unwrap();

        let expected = with_parent(&public, node.chunks_of(&public).await);
        assert_eq!(node.take_pushed(), expected);
    })
    .unwrap()
}

#[test]
fn an_update_pushes_the_new_and_deleted_chunks_of_a_matching_parent() {
    workers::block_on(async {
        let mut node = node().await;
        let created = node.article(PUBLIC, "Open text.");
        let public = recording(
            &mut node.failures,
            &node.pushed,
            node.mutator.create("Article", created),
        )
        .await
        .unwrap()
        .doc_id;
        let before = node.live_chunks_of(&public).await;
        node.take_pushed();
        let mut doc = node
            .mutator
            .get_for_update("Article", &public)
            .await
            .unwrap()
            .unwrap();
        doc.set("body", NormalValue::String("Edited text.".into()))
            .unwrap();

        let body = RapidHashSet::from_iter(["body".to_string()]);
        recording(
            &mut node.failures,
            &node.pushed,
            node.mutator.update("Article", doc, body),
        )
        .await
        .unwrap();

        let after = node.live_chunks_of(&public).await;
        assert!(!after.is_empty());
        let changed = before.symmetric_difference(&after).cloned().collect();
        assert_eq!(node.take_pushed(), with_parent(&public, changed));
    })
    .unwrap()
}

#[test]
fn a_delete_pushes_the_parent_alone_and_no_chunk_delete() {
    workers::block_on(async {
        let mut node = node().await;
        let (public, secret) = (
            node.article(PUBLIC, "Open text."),
            node.article(SECRET, "Hidden text."),
        );
        let public = recording(
            &mut node.failures,
            &node.pushed,
            node.mutator.create("Article", public),
        )
        .await
        .unwrap()
        .doc_id;
        let secret = recording(
            &mut node.failures,
            &node.pushed,
            node.mutator.create("Article", secret),
        )
        .await
        .unwrap()
        .doc_id;
        node.take_pushed();

        recording(
            &mut node.failures,
            &node.pushed,
            node.mutator.delete("Article", &public),
        )
        .await
        .unwrap();
        recording(
            &mut node.failures,
            &node.pushed,
            node.mutator.delete("Article", &secret),
        )
        .await
        .unwrap();

        // The parent's delete writes no chunk delete block, so it pushes the
        // parent's DocID alone, whether or not the replicator matches it.
        let expected = with_parent(&public, RapidHashSet::default());
        assert_eq!(node.take_pushed(), expected);
    })
    .unwrap()
}

#[test]
fn a_batch_create_pushes_only_the_chunks_of_a_matching_parent() {
    workers::block_on(async {
        let mut node = node().await;
        let (public, secret) = (
            node.article(PUBLIC, "Open text."),
            node.article(SECRET, "Hidden text."),
        );
        let batch = node.mutator.begin_batch().await.unwrap().unwrap();
        let operation: query::mutator::MutationBatchOperation = Arc::new(move |mutator, _| {
            let (public, secret) = (public.clone(), secret.clone());
            Box::pin(async move {
                let public = mutator.create("Article", public).await?.doc_id;
                mutator.create("Article", secret).await?;
                Ok(serde_json::json!(public.to_string()))
            })
        });

        let public = recording(&mut node.failures, &node.pushed, batch.run(operation))
            .await
            .unwrap();

        let public = DocID::from_string(public.as_str().unwrap()).unwrap();
        let expected = with_parent(&public, node.chunks_of(&public).await);
        assert_eq!(node.take_pushed(), expected);
    })
    .unwrap()
}
