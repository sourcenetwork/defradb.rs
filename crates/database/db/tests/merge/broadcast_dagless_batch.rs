//! A batch of writes to a `@dagless` collection makes no commits, so it has
//! nothing to broadcast and says nothing about a missing block.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use blockstore::DefraBlockstore;
use db::merge::BroadcastMutator;
use db::DB;
use document::{Document, NormalValue};
use p2p::sync::{SyncConfig, SyncCoordinator};
use query::mutator::DocMutator;
use storage::RegolithStore;

use super::push_docs_replay::ConnectedPeerTransport;

const SDL: &str = "type Reading @dagless { value: Int }";

/// Counts the warnings the broadcast code emits on the thread it is set on.
struct Warnings(Arc<AtomicUsize>);

impl tracing::Subscriber for Warnings {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() == tracing::Level::WARN && metadata.target().contains("broadcast_mutator")
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, _: &tracing::Event<'_>) {
        self.0.fetch_add(1, Ordering::AcqRel);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
fn a_batch_on_a_dagless_collection_warns_of_no_missing_block() {
    let warnings = Arc::new(AtomicUsize::new(0));
    let _recording = tracing::subscriber::set_default(Warnings(warnings.clone()));
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.set_network(edge::testing::edge());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let (sync, _events) = SyncCoordinator::new(
            ConnectedPeerTransport::new("sender", "receiver"),
            Arc::new(DefraBlockstore::new(store, true)),
            p2p::network::Network::on(edge::testing::edge()),
            SyncConfig::default(),
        )
        .await
        .unwrap();
        let mutator = BroadcastMutator::new(db.clone(), Arc::new(sync));

        let schema = db.get_collection("Reading").unwrap().unwrap().schema_arc();
        let mut reading = Document::new(schema);
        reading.set("value", NormalValue::Int(1)).unwrap();
        let batch = mutator.begin_batch().await.unwrap().unwrap();
        let operation: query::mutator::MutationBatchOperation = Arc::new(move |mutator, _| {
            let reading = reading.clone();
            Box::pin(async move {
                mutator.create("Reading", reading).await?;
                Ok(serde_json::Value::Null)
            })
        });
        batch.run(operation).await.unwrap();
    })
    .unwrap();
    assert_eq!(warnings.load(Ordering::Acquire), 0);
}
