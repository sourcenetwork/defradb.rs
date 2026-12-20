//! Compiled-query sharing: the shapes a node tells, what it does with a shape it is told, and the
//! inbox that holds them.

use std::sync::Arc;
use std::time::{Duration, Instant};

use db::compiled_queries::{CompiledQueries, CompiledQueryOptions, PeerInbox, SHARING_CAPACITY};
use db::DB;
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::sagax_bridge::sharing::{
    decode_shared_plan, should_share, MAX_SHARED_PLAN_BYTES, SHARED_PLAN_FORMAT,
};
use query::sagax_bridge::{SagaxConfig, SagaxRuntime};
use query::{QueryExecutor, QueryRequest, QueryRunner};
use regolith::sync::{ArrayQueue, Notify};
use sagax::{CompilePolicy, PlanEventKind};
use schema::CollectionVersion;
use serde_json::Value as JsonValue;
use storage::RegolithStore;

const SDL: &str = r#"
    type User { name: String age: Int b: Int c: Int d: Int e: Int }
    type Item { label: String weight: Int }
"#;

/// Five integer comparisons: the multi-filter gate picks a native stage on every SIMD tier, so a
/// node compiles the shape on its first run under default options.
const SHAPE: &str = "query { User(filter: {_and: [{age: {_gt: 2}}, {b: {_gt: 2}}, {c: {_gt: 2}}, {d: {_gt: 2}}, {e: {_lt: 15}}]}, order: {name: ASC}) { name age } }";
const OTHER: &str = "query { Item(order: {label: ASC}) { label weight } }";

type Runner = QueryRunner;

async fn seeded(docs: i64) -> (Arc<DB>, Vec<CollectionVersion>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::open_from_arc(store).await.unwrap());
    let versions = db
        .add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
    for version in &versions {
        for seq in 0..docs {
            let mut doc = Document::new(version.clone());
            let (text, number) = match version.name.as_str() {
                "User" => ("name", "age"),
                _ => ("label", "weight"),
            };
            doc.set(text, NormalValue::String(format!("n-{seq:02}")))
                .unwrap();
            doc.set(number, NormalValue::Int(seq)).unwrap();
            if version.name == "User" {
                for field in ["b", "c", "d", "e"] {
                    doc.set(field, NormalValue::Int(seq)).unwrap();
                }
            }
            mutator.create(&version.name, doc).await.unwrap();
        }
    }
    (db, versions)
}

fn forced_runtime(versions: &[CollectionVersion]) -> Arc<SagaxRuntime> {
    let runtime = Arc::new(
        SagaxRuntime::new(SagaxConfig {
            compile_policy: CompilePolicy::FirstRun,
            force_jit_multi_filter: true,
            ..SagaxConfig::default()
        })
        .unwrap(),
    );
    let mut sorted = versions.to_vec();
    sorted.sort_by(|a, b| a.version_id.cmp(&b.version_id));
    runtime.register(sorted.into_iter().map(Arc::new));
    runtime
}

fn runner(db: &Arc<DB>, versions: &[CollectionVersion], runtime: &Arc<SagaxRuntime>) -> Runner {
    QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), versions.to_vec())
        .with_sagax(runtime.clone())
}

async fn run(runner: &impl QueryExecutor, gql: &str) -> JsonValue {
    let resp = runner.execute(QueryRequest::new(gql)).await;
    assert!(!resp.has_errors(), "`{gql}` errored: {:?}", resp.errors);
    resp.data.expect("response data")
}

trait Condition: FnMut() -> bool {}

impl<F> Condition for F where F: FnMut() -> bool {}

fn wait_until(what: &str, mut done: impl Condition) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut backoff = Duration::from_millis(1);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(Duration::from_millis(50));
    }
}

fn collecting(runtime: &SagaxRuntime) -> Arc<ArrayQueue<Vec<u8>>> {
    let told = Arc::new(ArrayQueue::new(SHARING_CAPACITY));
    let sink = told.clone();
    runtime.set_share_sink(Arc::new(move |message| sink.push(message).is_ok()));
    told
}

/// A node that ran `SHAPE` until it compiled it, and the message it told.
fn teller(db: &Arc<DB>, versions: &[CollectionVersion]) -> (Arc<SagaxRuntime>, Vec<u8>) {
    let runtime = forced_runtime(versions);
    let told = collecting(&runtime);
    workers::block_on(async {
        let runner = runner(db, versions, &runtime);
        for _ in 0..5 {
            run(&runner, SHAPE).await;
            runtime.drain_all_jobs();
        }
    })
    .unwrap();
    assert!(runtime.stats().compiled >= 1, "{:?}", runtime.stats());
    let message = told.pop().expect("the compiled shape was told");
    (runtime, message)
}

#[test]
fn a_shape_the_node_ran_is_told_once_compiled() {
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let (runtime, message) = teller(&db, &versions);
    assert_eq!(message[0], SHARED_PLAN_FORMAT);
    assert!(decode_shared_plan(&message).is_some());
    assert_eq!(runtime.stats().unsent, 0);
}

#[test]
fn a_shape_nobody_takes_is_counted_unsent() {
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let runtime = forced_runtime(&versions);
    runtime.set_share_sink(Arc::new(|_| false));
    workers::block_on(async {
        let runner = runner(&db, &versions, &runtime);
        for _ in 0..5 {
            run(&runner, SHAPE).await;
            runtime.drain_all_jobs();
        }
    })
    .unwrap();
    assert!(runtime.stats().compiled >= 1);
    assert!(runtime.stats().unsent >= 1, "{:?}", runtime.stats());
    assert_eq!(runtime.stats().shared, 0);
}

#[test]
fn a_shape_a_peer_told_is_prepared_and_never_told_onward() {
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let (_, message) = teller(&db, &versions);
    let plan = decode_shared_plan(&message).unwrap();

    let peer = forced_runtime(&versions);
    let onward = collecting(&peer);
    assert!(peer.accept_peer_plan(plan).unwrap());
    assert!(
        !peer.accept_peer_plan(plan).unwrap(),
        "a known plan is skipped"
    );
    peer.drain_all_jobs();
    assert!(peer.stats().compiled >= 1, "{:?}", peer.stats());

    let events = peer.disseminator().drain_events();
    assert!(events
        .iter()
        .any(|e| e.kind == PlanEventKind::ImportedFromPeer));
    let compiled: Vec<_> = events
        .iter()
        .filter(|e| e.kind == PlanEventKind::Compiled)
        .collect();
    assert!(!compiled.is_empty());
    assert!(compiled
        .iter()
        .all(|e| e.exec_count == 0 && !should_share(e.kind, e.exec_count)));
    assert!(onward.pop().is_none(), "a heard shape was told onward");
    assert_eq!(peer.stats().unsent, 0);

    let prepared = peer.stats().prepared;
    workers::block_on(async {
        let compiled = runner(&db, &versions, &peer);
        let plain = QueryRunner::new(db::AutoCommitFetcher::new(db.clone()), versions.clone());
        assert_eq!(run(&compiled, SHAPE).await, run(&plain, SHAPE).await);
    })
    .unwrap();
    peer.drain_all_jobs();
    assert_eq!(
        peer.stats().prepared,
        prepared,
        "the heard shape was found ready"
    );
    assert!(peer.stats().answered >= 1);
}

#[test]
fn a_plan_that_does_not_fit_the_collections_is_refused() {
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let (_, message) = teller(&db, &versions);
    let plan = decode_shared_plan(&message).unwrap();

    let bare = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
    assert!(bare.accept_peer_plan(plan).is_err());
    assert!(forced_runtime(&versions)
        .accept_peer_plan(&[0xff; 9])
        .is_err());
    assert_eq!(bare.disseminator().drain_events().len(), 0);
}

#[test]
fn the_inbox_drops_what_is_not_a_plan_and_what_does_not_fit() {
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let (_, message) = teller(&db, &versions);
    let runtime = forced_runtime(&versions);
    let inbox = PeerInbox::new(runtime.clone(), Arc::new(Notify::new()));

    assert!(!inbox.offer(&[]));
    assert!(!inbox.offer(&[SHARED_PLAN_FORMAT + 1, 1, 2, 3]));
    assert!(!inbox.offer(&[SHARED_PLAN_FORMAT]));
    let mut oversize = vec![SHARED_PLAN_FORMAT];
    oversize.extend(vec![1u8; MAX_SHARED_PLAN_BYTES]);
    assert!(!inbox.offer(&oversize));
    assert_eq!(runtime.stats().refused, 4);

    assert!(inbox.offer(&[SHARED_PLAN_FORMAT, 0xff, 0xff]));
    assert!(inbox.offer(&message));
    assert!(inbox.round());
    assert!(inbox.round());
    assert!(!inbox.round());
    let stats = runtime.stats();
    assert_eq!(stats.refused, 5, "the garbage plan fails its type check");
    assert_eq!(stats.received, 1);
}

#[test]
fn a_full_inbox_drops_and_counts() {
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let (_, message) = teller(&db, &versions);
    let runtime = forced_runtime(&versions);
    let inbox = PeerInbox::new(runtime.clone(), Arc::new(Notify::new()));
    for _ in 0..SHARING_CAPACITY {
        assert!(inbox.offer(&message));
    }
    assert!(!inbox.offer(&message));
    assert!(!inbox.offer(&message));
    assert_eq!(runtime.stats().refused, 2);
    let mut rounds = 0;
    while inbox.round() {
        rounds += 1;
    }
    assert_eq!(rounds, SHARING_CAPACITY);
    assert_eq!(
        runtime.stats().received,
        1,
        "the same plan is prepared once"
    );
}

#[test]
fn a_local_job_runs_before_a_waiting_peer_plan() {
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let (_, message) = teller(&db, &versions);

    let runtime = forced_runtime(&versions);
    let inbox = PeerInbox::new(runtime.clone(), Arc::new(Notify::new()));
    assert!(inbox.offer(&message));
    workers::block_on(async {
        run(&runner(&db, &versions, &runtime), OTHER).await;
    })
    .unwrap();

    assert!(inbox.round());
    let kinds: Vec<_> = runtime
        .disseminator()
        .drain_events()
        .iter()
        .filter(|e| {
            matches!(
                e.kind,
                PlanEventKind::Lowered | PlanEventKind::ImportedFromPeer
            )
        })
        .map(|e| e.kind)
        .collect();
    assert_eq!(
        kinds,
        [PlanEventKind::Lowered, PlanEventKind::ImportedFromPeer]
    );
}

#[test]
fn the_job_task_prepares_the_shapes_peers_tell() {
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let (_, message) = teller(&db, &versions);

    let handle = workers::block_on(CompiledQueries::start(
        &db,
        CompiledQueryOptions::default().with_sharing(true),
    ))
    .unwrap()
    .unwrap();
    let ends = handle.share().expect("sharing is on");
    assert!(ends.inbox.offer(&message));
    assert!(ends.inbox.offer(&[SHARED_PLAN_FORMAT, 0xff]));
    wait_until("the shapes to be prepared or refused", || {
        let stats = handle.stats();
        stats.received == 1 && stats.refused == 1
    });
}

#[test]
fn a_node_with_sharing_off_has_nothing_to_share() {
    let (db, _) = workers::block_on(seeded(1)).unwrap();
    let handle = workers::block_on(CompiledQueries::start(&db, CompiledQueryOptions::default()))
        .unwrap()
        .unwrap();
    assert!(handle.share().is_none());
}

#[test]
fn a_collection_added_after_the_start_is_known_to_the_shapes_peers_tell() {
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let (_, message) = teller(&db, &versions);

    let late = workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        Arc::new(DB::open_from_arc(store).await.unwrap())
    })
    .unwrap();
    let handle = workers::block_on(CompiledQueries::start(
        &late,
        CompiledQueryOptions::default().with_sharing(true),
    ))
    .unwrap()
    .unwrap();
    workers::block_on(late.add_collection(&RequestContext::ambient(), SDL))
        .unwrap()
        .unwrap();
    let ends = handle.share().expect("sharing is on");
    assert!(ends.inbox.offer(&message));
    wait_until("the shape to be prepared", || handle.stats().received == 1);
    assert_eq!(handle.stats().refused, 0);
}

#[test]
fn dropping_sharing_ends_counts_compiled_shapes_as_unsent() {
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let handle = workers::block_on(CompiledQueries::start(
        &db,
        CompiledQueryOptions::default().with_sharing(true),
    ))
    .unwrap()
    .unwrap();
    let ends = handle.share().expect("sharing is on");
    drop(ends);

    let runner =
        Runner::new(db::AutoCommitFetcher::new(db), versions).with_sagax(handle.runtime().clone());
    let response = workers::block_on(runner.execute(QueryRequest::new(SHAPE))).unwrap();
    assert!(!response.has_errors(), "{:?}", response.errors);
    wait_until("the dropped ends to refuse the compiled shape", || {
        handle.stats().unsent >= 1
    });
    assert_eq!(handle.stats().shared, 0);
}

#[test]
fn compiled_shapes_reach_the_sharing_outbox() {
    let (db, versions) = workers::block_on(seeded(20)).unwrap();
    let handle = workers::block_on(CompiledQueries::start(
        &db,
        CompiledQueryOptions::default().with_sharing(true),
    ))
    .unwrap()
    .unwrap();
    let mut ends = handle.share().expect("sharing is on");

    let runner =
        Runner::new(db::AutoCommitFetcher::new(db), versions).with_sagax(handle.runtime().clone());
    let response = workers::block_on(runner.execute(QueryRequest::new(SHAPE))).unwrap();
    assert!(!response.has_errors(), "{:?}", response.errors);

    let message = workers::block_on(workers::timeout(
        Duration::from_secs(10),
        ends.outbox.recv(),
    ))
    .unwrap()
    .expect("compiled shape arrived in outbox")
    .expect("outbox stayed open");
    assert!(decode_shared_plan(&message).is_some());
}
