//! A pinc peer publishes the query shapes it compiled on the sharing topic. Reaching another peer
//! needs a hub, which the integration tests' `a_peer_compiles_a_query_shape_another_node_ran` has.
#![cfg(feature = "pinc")]

use std::sync::Arc;
use std::time::Duration;

use db::compiled_queries::{CompiledQueries, CompiledQueryOptions};
use db::write::autocommit::AutoCommitMutator;
use db::DB;
use defra_core::RequestContext;
use defra_p2p_adapter::{spawn_compiled_query_sharing, PincPeer, PincPeerConfig};
use defra_pinc::PincEndpointConfig;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use storage::RegolithStore;

const SDL: &str = "type Reading { name: String a: Int b: Int c: Int d: Int e: Int }";
const SHAPE: &str = "query { Reading(filter: {_and: [{a: {_gt: 0}}, {b: {_gt: 0}}, {c: {_gt: 0}}, {d: {_gt: 0}}, {e: {_gt: 0}}]}, order: {name: ASC}) { name a } }";

struct Side {
    peer: Arc<PincPeer<RegolithStore>>,
    queries: CompiledQueries,
    runner: QueryRunner<db::AutoCommitFetcher<RegolithStore>>,
    _sharing: edge::Service,
}

async fn side(edge: &edge::Edge) -> Side {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
    let versions = database
        .add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let mutator = AutoCommitMutator::new(database.clone());
    for seq in 0..5 {
        let mut doc = Document::new(versions[0].clone());
        doc.set("name", NormalValue::String(format!("r{seq}")))
            .unwrap();
        for field in ["a", "b", "c", "d", "e"] {
            doc.set(field, NormalValue::Int(seq + 1)).unwrap();
        }
        mutator.create("Reading", doc).await.unwrap();
    }
    let document_acp: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(
        Arc::new(acp::MemoryZanzibarStore::new()),
    ));
    let endpoint = PincEndpointConfig::new(
        defra_pinc::generate_seed().expect("peer key"),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    );
    let config = PincPeerConfig::new(endpoint, document_acp, edge.clone());
    let peer = Arc::new(
        PincPeer::start(
            store,
            database.clone(),
            Arc::new(events::ChannelBus::new()),
            config,
        )
        .await
        .expect("start peer"),
    );
    let queries = CompiledQueries::start(
        &database,
        CompiledQueryOptions::default().with_sharing(true),
    )
    .await
    .unwrap();
    let ends = queries.share().expect("sharing is on");
    let sharing = spawn_compiled_query_sharing(peer.application_topics.clone(), ends, edge);
    let runner = QueryRunner::new(db::AutoCommitFetcher::new(database), versions)
        .with_sagax(queries.runtime().clone());
    Side {
        peer,
        queries,
        runner,
        _sharing: sharing,
    }
}

trait Condition: FnMut() -> bool {}

impl<F> Condition for F where F: FnMut() -> bool {}

async fn wait_for(what: &str, mut done: impl Condition) {
    let waited = p2p::rt::time::timeout(Duration::from_secs(60), async {
        while !done() {
            p2p::rt::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(waited.is_ok(), "timed out waiting for {what}");
}

#[nuclei::test]
async fn a_shape_the_peer_compiled_is_published_on_the_sharing_topic() {
    let edge = edge::testing::edge();
    let teller = side(&edge).await;

    let response = teller.runner.execute(QueryRequest::new(SHAPE)).await;
    assert!(!response.has_errors(), "{:?}", response.errors);
    wait_for("the peer to publish its shape", || {
        let stats = teller.queries.stats();
        stats.compiled >= 1 && stats.shared + stats.unsent >= 1
    })
    .await;
    let told = teller.queries.stats();
    assert_eq!(
        (told.shared, told.unsent, told.refused),
        (1, 0, 0),
        "the shape was not published: {told:?}"
    );

    teller.peer.shutdown.shutdown().await;
}
