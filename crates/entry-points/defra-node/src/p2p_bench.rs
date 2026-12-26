//! Two-node peer-to-peer replication benchmarks.
//!
//! These measure how long it takes a write on one [`Node`] to become readable on
//! a second [`Node`] in the same process, connected over pinc on loopback.
//!
//! They are written as `#[ignore]`d tests rather than as criterion benchmarks. Criterion
//! is built around many short, repeatable iterations of a pure function, whereas a single
//! iteration here has to build two nodes, establish a pinc session and wait for
//! network convergence. Criterion's sampling would spend most of its time on node
//! construction, and its statistics would describe that rather than replication. A plain
//! test that runs each size once and prints the spans it measured is both cheaper and
//! more honest.
//!
//! Run with:
//!
//! ```text
//! cargo test -p defra-node --features p2p p2p_bench -- --ignored --nocapture
//! ```

use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use super::{Node, PeerKeySource, PincConfig, QueryResponse, SyncTuning};

/// Document-set sizes each benchmark is run against.
const DOC_COUNTS: &[usize] = &[1, 50, 500];

/// History depths [`bench_catch_up_by_history_depth`] is run against.
///
/// A depth of one thousand cannot currently be measured: catching up on a DAG that deep
/// overflows the stack of a runtime thread and aborts the process, which points at an
/// unbounded recursive walk somewhere in the fetch-and-merge path. This should be extended
/// once that walk is bounded or made iterative.
const CATCH_UP_DEPTHS: &[usize] = &[10, 100, 500];

/// Document-set sizes [`bench_pull_by_document_count`] is run against.
///
/// These mirror the Go `Sync_Pull/docs=1` and `Sync_Pull/docs=50` benchmarks so the two
/// sets of rows can be read side by side.
const PULL_DOC_COUNTS: &[usize] = &[1, 50];

/// How long to keep polling the receiving node after `sync_documents` has returned.
///
/// The call is supposed to have waited for the documents itself, so anything that only
/// shows up during this window arrived after the call claimed to be finished.
const PULL_SETTLE_WINDOW: Duration = Duration::from_secs(5);

/// How long to wait for a node to converge before giving up.
const CONVERGENCE_TIMEOUT: Duration = Duration::from_secs(120);

/// How often to re-query the receiving node while waiting for convergence.
///
/// This is deliberately far tighter than the interval used by the correctness tests in
/// `p2p_tests`, because it bounds the resolution of every latency reported here: a
/// measured latency can overshoot the true one by up to this much.
const POLL_INTERVAL: Duration = Duration::from_millis(1);

const BENCH_SDL: &str = "type User { name: String age: Int }";

fn bench_p2p_config() -> PincConfig {
    PincConfig {
        bind: std::net::SocketAddr::from((IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        load_persisted_collections: false,
        peer_key: PeerKeySource::File,
        sync: SyncTuning::default(),
        ..Default::default()
    }
}

/// The wall-clock spans captured by one benchmark run.
struct ReplicationSpans {
    /// Time spent issuing the create mutations on the sending node, measured from the
    /// first mutation being issued to the last one returning.
    ///
    /// On the push path this overlaps with replication - the replicator starts pushing
    /// the earlier documents while the later ones are still being written.
    local_write: Duration,

    /// Time from the first create mutation being issued on the sending node to a query
    /// against the receiving node returning every document.
    ///
    /// This is the write-to-remote-visible latency. It is bounded by an actual read of
    /// the receiving node's data, not by an internal event, so it includes everything
    /// between the two: local commit, push, block transfer, merge, and the receiving
    /// node's read path.
    visible: Duration,

    /// Time from the last create mutation returning on the sending node to the receiving
    /// node having every document.
    ///
    /// This isolates the replication tail from the cost of producing the writes, and is
    /// the more meaningful figure at larger document counts, where issuing the mutations
    /// dominates [`ReplicationSpans::visible`].
    tail: Duration,
}

/// Builds a node with peer-to-peer enabled and the benchmark schema installed.
async fn build_bench_node() -> Node {
    let node = Node::builder()
        .with_pinc(bench_p2p_config())
        .build()
        .await
        .expect("build P2P node");
    node.add_collection(BENCH_SDL)
        .await
        .expect("add bench schema");

    node
}

async fn listen_addr(node: &Node) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let addrs = node
            .p2p()
            .expect("P2P should be enabled")
            .listen_addresses()
            .await
            .expect("listen_addresses should succeed");
        if let Some(addr) = addrs.first() {
            return addr.clone();
        }
        assert!(
            Instant::now() < deadline,
            "node never exposed a P2P listen address"
        );
        edge::testing::edge().sleep(POLL_INTERVAL).await;
    }
}

async fn await_connected_peer(node: &Node) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let peers = node
            .p2p()
            .expect("P2P should be enabled")
            .connected_peers()
            .await
            .expect("connected_peers should succeed");
        if !peers.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "node never reported a connected peer"
        );
        edge::testing::edge().sleep(POLL_INTERVAL).await;
    }
}

/// Connects the two nodes and configures `sender` to replicate `User` to `receiver`.
///
/// All of this is done before any timing starts, so that the benchmarks measure the
/// replication of writes rather than the cost of establishing the relationship.
async fn connect_and_replicate(sender: &Node, receiver: &Node) {
    let sender_addr = listen_addr(sender).await;
    let receiver_addr = listen_addr(receiver).await;

    let sender_p2p = sender.p2p().expect("sender P2P should be enabled");
    let receiver_p2p = receiver.p2p().expect("receiver P2P should be enabled");

    sender_p2p
        .connect_peer(&receiver_addr)
        .await
        .expect("connect sender to receiver");
    await_connected_peer(sender).await;
    await_connected_peer(receiver).await;

    let collections = vec!["User".to_string()];
    sender_p2p
        .add_collections(collections.clone())
        .await
        .expect("subscribe sender to User");
    receiver_p2p
        .add_collections(collections.clone())
        .await
        .expect("subscribe receiver to User");

    receiver_p2p
        .add_replicator(
            collections.clone(),
            Some(&sender_addr),
            Default::default(),
            Vec::new(),
            None,
        )
        .await
        .expect("authorize sender on receiver");
    sender_p2p
        .add_replicator(
            collections,
            Some(&receiver_addr),
            Default::default(),
            Vec::new(),
            None,
        )
        .await
        .expect("set replicator from sender to receiver");
}

/// Connects `receiver` to `sender` without configuring any replicator.
///
/// [`connect_and_replicate`] cannot be used for the pull benchmark: the replicator it
/// installs backfills documents that already exist on the sender - that is exactly what
/// [`measure_catch_up`] relies on - which would deliver the documents before
/// `sync_documents` is ever called. A bare connection is also all the serving side needs,
/// since it authorizes DocSync heads for any connected peer.
async fn connect_only(sender: &Node, receiver: &Node) {
    let sender_addr = listen_addr(sender).await;

    let sender_p2p = sender.p2p().expect("sender P2P should be enabled");
    let receiver_p2p = receiver.p2p().expect("receiver P2P should be enabled");

    receiver_p2p
        .connect_peer(&sender_addr)
        .await
        .expect("connect receiver to sender");
    await_connected_peer(receiver).await;
    await_connected_peer(sender).await;

    let collections = vec!["User".to_string()];
    sender_p2p
        .add_collections(collections.clone())
        .await
        .expect("subscribe sender to User");
    receiver_p2p
        .add_collections(collections)
        .await
        .expect("subscribe receiver to User");
}

/// Returns the number of `User` documents currently readable on the node.
async fn user_count(node: &Node) -> usize {
    let response = node.execute("query { User { _docID } }").await;
    assert!(
        response.errors.is_empty(),
        "query returned errors: {:?}",
        response.errors
    );

    response
        .data
        .as_ref()
        .and_then(|data| data.get("User"))
        .and_then(|users| users.as_array())
        .map(|users| users.len())
        .unwrap_or(0)
}

/// Polls the node until it holds `expected` documents, or panics on timeout.
async fn await_user_count(node: &Node, expected: usize) {
    let deadline = Instant::now() + CONVERGENCE_TIMEOUT;
    loop {
        let count = user_count(node).await;
        if count >= expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "receiving node reached only {count} of {expected} documents within {CONVERGENCE_TIMEOUT:?}"
        );
        edge::testing::edge().sleep(POLL_INTERVAL).await;
    }
}

/// Stops both nodes before the next measurement builds more.
///
/// Neither `Node` nor the `P2PLifecycle` it owns has a `Drop` impl, so the pinc
/// endpoint and its background tasks survive the nodes going out of scope. Without this,
/// every size in a benchmark would run alongside the leftovers of all the earlier ones.
async fn shutdown_nodes(sender: &Node, receiver: &Node) {
    sender.shutdown().await.unwrap();
    receiver.shutdown().await.unwrap();
}

/// Returns the `_docID` of the single document a create mutation reported.
fn created_doc_id(response: &QueryResponse) -> String {
    response
        .data
        .as_ref()
        .and_then(|data| data.get("add_User"))
        .and_then(|users| users.as_array())
        .and_then(|users| users.first())
        .and_then(|user| user.get("_docID"))
        .and_then(|id| id.as_str())
        .expect("created document should have a _docID")
        .to_string()
}

/// Runs one replication measurement for `doc_count` documents.
async fn measure_replication(doc_count: usize) -> ReplicationSpans {
    let sender = build_bench_node().await;
    let receiver = build_bench_node().await;
    connect_and_replicate(&sender, &receiver).await;

    let start = Instant::now();
    for i in 0..doc_count {
        let response = sender
            .execute(&format!(
                r#"mutation {{ add_User(input: {{name: "User-{i}", age: {}}}) {{ _docID }} }}"#,
                i % 100
            ))
            .await;
        assert!(
            response.errors.is_empty(),
            "create mutation returned errors: {:?}",
            response.errors
        );
    }
    let local_write = start.elapsed();

    await_user_count(&receiver, doc_count).await;
    let visible = start.elapsed();

    shutdown_nodes(&sender, &receiver).await;

    ReplicationSpans {
        local_write,
        visible,
        tail: visible.saturating_sub(local_write),
    }
}

fn report(doc_count: usize, spans: &ReplicationSpans) {
    let docs = doc_count as f64;
    let visible_secs = spans.visible.as_secs_f64();
    let throughput = if visible_secs > 0.0 {
        docs / visible_secs
    } else {
        f64::INFINITY
    };

    println!(
        "docs={doc_count:<4} visible={:>9.2?}  local_write={:>9.2?}  tail={:>9.2?}  {throughput:>9.1} docs/s",
        spans.visible, spans.local_write, spans.tail
    );
}

/// Measures write-to-remote-visible latency and replication throughput for the live push
/// path, across [`DOC_COUNTS`].
#[test]
#[ignore = "benchmark: spins up two networked nodes per document count"]
fn bench_two_node_push_replication() {
    edge::testing::edge()
        .block_on(async {
            println!("two-node push replication (poll resolution {POLL_INTERVAL:?})");
            for &doc_count in DOC_COUNTS {
                let spans = measure_replication(doc_count).await;
                report(doc_count, &spans);
            }
        })
        .unwrap()
}

/// Measures how long a receiving node takes to catch up on a document whose history was
/// built while it was not yet replicating, across increasing history depths.
///
/// The updates are applied before the receiving node exists, so it has to fetch the whole
/// DAG in one go once replication begins. The reported latency is the time from the
/// receiving node starting to connect through to it reading the final value, and so
/// includes connection establishment - unlike the push benchmark, that setup is part of
/// what a late-joining node has to pay.
#[test]
#[ignore = "benchmark: spins up two networked nodes per history depth"]
fn bench_catch_up_by_history_depth() {
    edge::testing::edge()
        .block_on(async {
            println!("catch-up by history depth (poll resolution {POLL_INTERVAL:?})");
            for &depth in CATCH_UP_DEPTHS {
                let latency = measure_catch_up(depth).await;
                let updates_per_sec = depth as f64 / latency.as_secs_f64();
                println!(
                    "updates={depth:<5} catch_up={latency:>9.2?}  {updates_per_sec:>9.1} updates/s"
                );
            }
        })
        .unwrap()
}

/// Returns the time taken for a receiving node to converge on a document that already has
/// `update_count` updates in its history when replication is configured.
async fn measure_catch_up(update_count: usize) -> Duration {
    let sender = build_bench_node().await;

    let response = sender
        .execute(r#"mutation { add_User(input: {name: "Historic", age: 0}) { _docID } }"#)
        .await;
    assert!(
        response.errors.is_empty(),
        "create mutation returned errors: {:?}",
        response.errors
    );

    let doc_id = created_doc_id(&response);

    for age in 1..=update_count {
        let response = sender
            .execute(&format!(
                r#"mutation {{ update_User(docID: "{doc_id}", input: {{age: {age}}}) {{ _docID }} }}"#
            ))
            .await;
        assert!(
            response.errors.is_empty(),
            "update mutation returned errors: {:?}",
            response.errors
        );
    }

    // The receiving node is built only once the history exists, both because that is the
    // scenario being measured - a node joining a document that already has a deep DAG -
    // and because an idle node left waiting through a long write phase eventually becomes
    // undialable.
    let receiver = build_bench_node().await;

    let start = Instant::now();
    connect_and_replicate(&sender, &receiver).await;
    await_user_age(&receiver, update_count as i64).await;
    let elapsed = start.elapsed();
    print_peer_fetches(&receiver).await;

    shutdown_nodes(&sender, &receiver).await;

    elapsed
}

/// Prints what the node measured about its fetches from each peer.
async fn print_peer_fetches(node: &Node) {
    let status = node
        .p2p()
        .expect("p2p")
        .sync_status()
        .await
        .expect("sync status");
    for peer in status["peer_fetches"].as_array().into_iter().flatten() {
        println!("  peer_fetches {peer}");
    }
}

/// Polls the node until its single `User` document reports `expected` as its age.
async fn await_user_age(node: &Node, expected: i64) {
    let deadline = Instant::now() + CONVERGENCE_TIMEOUT;
    loop {
        let response = node.execute("query { User { age } }").await;
        assert!(
            response.errors.is_empty(),
            "query returned errors: {:?}",
            response.errors
        );

        let age = response
            .data
            .as_ref()
            .and_then(|data| data.get("User"))
            .and_then(|users| users.as_array())
            .and_then(|users| users.first())
            .and_then(|user| user.get("age"))
            .and_then(|age| age.as_i64());
        if age == Some(expected) {
            return;
        }

        assert!(
            Instant::now() < deadline,
            "receiving node reached age {age:?} rather than {expected} within {CONVERGENCE_TIMEOUT:?}"
        );
        edge::testing::edge().sleep(POLL_INTERVAL).await;
    }
}

/// The outcome of one `sync_documents` measurement.
struct PullOutcome {
    /// Wall-clock duration of the `sync_documents` call itself.
    call: Duration,

    /// Whether `sync_documents` returned `Ok`.
    returned_ok: bool,

    /// Number of asked documents a successful `sync_documents` outcome reported
    /// as missing.
    missing: Option<usize>,

    /// Documents readable on the receiving node the moment `sync_documents` returned.
    arrived: usize,

    /// Documents readable on the receiving node after a further
    /// [`PULL_SETTLE_WINDOW`] of polling.
    ///
    /// Anything beyond [`PullOutcome::arrived`] landed after the call had already
    /// reported completion.
    settled: usize,
}

/// Pulls `doc_count` documents that the receiving node has never replicated.
///
/// The sender writes the documents before the two nodes are connected, and no replicator
/// is configured in either direction, so the only thing that can move them is the
/// receiver's own `sync_documents` call.
async fn measure_pull(doc_count: usize) -> PullOutcome {
    let sender = build_bench_node().await;

    let mut doc_ids = Vec::with_capacity(doc_count);
    for i in 0..doc_count {
        let response = sender
            .execute(&format!(
                r#"mutation {{ add_User(input: {{name: "User-{i}", age: {}}}) {{ _docID }} }}"#,
                i % 100
            ))
            .await;
        assert!(
            response.errors.is_empty(),
            "create mutation returned errors: {:?}",
            response.errors
        );

        doc_ids.push(created_doc_id(&response));
    }

    // Built after the writes for the same reason as in `measure_catch_up`: an idle node
    // left waiting through a long write phase eventually becomes undialable.
    let receiver = build_bench_node().await;
    connect_only(&sender, &receiver).await;
    assert_eq!(
        user_count(&receiver).await,
        0,
        "receiving node must not hold any documents before the pull"
    );

    let start = Instant::now();
    let result = receiver
        .p2p()
        .expect("receiver P2P should be enabled")
        .sync_documents("User", doc_ids, None)
        .await;
    let (returned_ok, missing) = match result {
        Ok(outcome) => (true, Some(outcome.missing.len())),
        Err(_) => (false, None),
    };
    let call = start.elapsed();

    let arrived = user_count(&receiver).await;

    let settle_deadline = Instant::now() + PULL_SETTLE_WINDOW;
    let mut settled = arrived;
    while settled < doc_count && Instant::now() < settle_deadline {
        edge::testing::edge().sleep(POLL_INTERVAL).await;
        settled = user_count(&receiver).await;
    }

    shutdown_nodes(&sender, &receiver).await;

    PullOutcome {
        call,
        returned_ok,
        missing,
        arrived,
        settled,
    }
}

/// Measures how long `sync_documents` takes to pull documents the receiving node has
/// never seen, across [`PULL_DOC_COUNTS`].
///
/// The duration is only half the result. The outcome names the documents that
/// did not merge before the call returned; the count on the receiving node
/// shows what was readable at that moment and what arrived later.
#[test]
#[ignore = "benchmark: spins up two networked nodes per document count"]
fn bench_pull_by_document_count() {
    edge::testing::edge().block_on(async {
    println!("document pull via sync_documents (poll resolution {POLL_INTERVAL:?})");
    for &doc_count in PULL_DOC_COUNTS {
        let outcome = measure_pull(doc_count).await;
        let returned = if outcome.returned_ok { "Ok" } else { "Err" };
        let missing = outcome
            .missing
            .map(|count| count.to_string())
            .unwrap_or_else(|| "-".into());
        let late = if outcome.returned_ok && outcome.missing == Some(0) && outcome.arrived < doc_count {
            "  REPORTED COMPLETE, DOCUMENTS ARRIVED LATER"
        } else {
            ""
        };

        println!(
            "docs={doc_count:<4} call={:>9.2?}  returned={returned:<3}  missing={missing:<4}  arrived={:>4}/{doc_count:<4} settled={:>4}/{doc_count:<4}{late}",
            outcome.call, outcome.arrived, outcome.settled
        );
    }
})
    .unwrap()
}

/// Provider counts [`bench_pull_from_providers`] is run against.
const PROVIDER_COUNTS: &[usize] = &[1, 2, 4];

/// Updates in the history every provider holds.
const PROVIDER_HISTORY_DEPTH: usize = 200;

/// What one pull from several providers cost.
struct ProviderPull {
    elapsed: Duration,
    /// CAR bytes received from each provider, finished fetches and in-flight ones.
    bytes: Vec<u64>,
    /// CAR fetches made to each provider.
    fetches: Vec<u64>,
}

/// Pulls one document's history onto a fresh node connected to `providers` nodes that
/// all hold it, and records the bytes each provider sent.
async fn measure_pull_from_providers(providers: usize) -> ProviderPull {
    let origin = build_bench_node().await;
    let response = origin
        .execute(r#"mutation { add_User(input: {name: "Shared", age: 0}) { _docID } }"#)
        .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let doc_id = created_doc_id(&response);
    for age in 1..=PROVIDER_HISTORY_DEPTH {
        let response = origin
            .execute(&format!(
                r#"mutation {{ update_User(docID: "{doc_id}", input: {{age: {age}}}) {{ _docID }} }}"#
            ))
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
    }

    let mut nodes = vec![origin];
    for _ in 1..providers {
        let replica = build_bench_node().await;
        connect_and_replicate(&nodes[0], &replica).await;
        await_user_age(&replica, PROVIDER_HISTORY_DEPTH as i64).await;
        nodes.push(replica);
    }

    let receiver = build_bench_node().await;
    for provider in &nodes {
        connect_only(provider, &receiver).await;
    }

    let start = Instant::now();
    receiver
        .p2p()
        .expect("receiver P2P should be enabled")
        .sync_documents("User", vec![doc_id], None)
        .await
        .expect("sync_documents");
    await_user_age(&receiver, PROVIDER_HISTORY_DEPTH as i64).await;
    let elapsed = start.elapsed();

    let status = receiver
        .p2p()
        .expect("p2p")
        .sync_status()
        .await
        .expect("sync status");
    let bytes = status["peer_fetches"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|peer| {
            peer["bytes"].as_u64().unwrap_or(0) + peer["in_flight_bytes"].as_u64().unwrap_or(0)
        })
        .collect();
    let fetches = status["peer_fetches"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|peer| peer["fetches"].as_u64().unwrap_or(0))
        .collect();

    receiver.shutdown().await.unwrap();
    for node in &nodes {
        node.shutdown().await.unwrap();
    }
    ProviderPull {
        elapsed,
        bytes,
        fetches,
    }
}

/// Measures whether pulling from more providers costs more bytes than the history is
/// worth: each block sync asks every provider for the same CAR and keeps the first.
#[test]
#[ignore = "benchmark: spins up several networked nodes per provider count"]
fn bench_pull_from_providers() {
    edge::testing::edge()
        .block_on(async {
            println!("pull of a {PROVIDER_HISTORY_DEPTH}-update history from N providers");
            for &providers in PROVIDER_COUNTS {
                let pull = measure_pull_from_providers(providers).await;
                let total: u64 = pull.bytes.iter().sum();
                println!(
                    "providers={providers} elapsed={:>9.2?} total_bytes={total:>9} bytes={:?} fetches={:?}",
                    pull.elapsed, pull.bytes, pull.fetches
                );
            }
        })
        .unwrap()
}

mod replicator_writes;

/// Concurrent writers [`bench_concurrent_writers`] is run with.
const WRITER_COUNTS: &[usize] = &[1, 4, 16, 64];

/// Documents one [`bench_concurrent_writers`] run writes, split evenly across its
/// writers.
const WRITER_DOC_COUNTS: &[usize] = &[64, 512];

/// How often [`bench_concurrent_writers`] reads the receiving node for new documents.
///
/// Coarser than [`POLL_INTERVAL`]: every read returns every document seen so far, so a
/// 1 ms poll on 512 documents would load the receiver more than the writes do. A
/// latency can overshoot the true one by up to this much.
const WRITER_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// One [`bench_concurrent_writers`] run: the latency of each document from its create
/// being issued on the sender to the receiver first returning it, and the CPU each
/// thread of the process used meanwhile.
struct WriterRun {
    latencies: Vec<Duration>,
    wall: Duration,
    threads: Vec<(String, Duration)>,
}

/// `writers` writers create `doc_count` documents on the sender between them, each
/// waiting for its create to return before issuing its next, while the receiver is
/// read every [`WRITER_POLL_INTERVAL`] for the documents it holds.
async fn measure_writers(writers: usize, doc_count: usize) -> WriterRun {
    let sender = build_bench_node().await;
    let receiver = build_bench_node().await;
    connect_and_replicate(&sender, &receiver).await;

    let before = thread_cpu();
    let start = Instant::now();
    let per_writer = doc_count / writers;
    let write = futures::future::join_all((0..writers).map(|writer| {
        let sender = &sender;
        async move {
            let mut issued = Vec::with_capacity(per_writer);
            for i in 0..per_writer {
                let at = Instant::now();
                let response = sender
                    .execute(&format!(
                        r#"mutation {{ add_User(input: {{name: "W{writer}-{i}", age: {i}}}) {{ _docID }} }}"#
                    ))
                    .await;
                assert!(
                    response.errors.is_empty(),
                    "create mutation returned errors: {:?}",
                    response.errors
                );
                issued.push((created_doc_id(&response), at));
            }
            issued
        }
    }));
    let watch = async {
        let deadline = start + CONVERGENCE_TIMEOUT;
        let mut seen = std::collections::BTreeMap::<String, Instant>::new();
        while seen.len() < per_writer * writers {
            assert!(
                Instant::now() < deadline,
                "receiving node reached only {} of {} documents within {CONVERGENCE_TIMEOUT:?}",
                seen.len(),
                per_writer * writers
            );
            let response = receiver.execute("query { User { _docID } }").await;
            let now = Instant::now();
            let users = response
                .data
                .as_ref()
                .and_then(|data| data.get("User"))
                .and_then(|users| users.as_array());
            for id in users
                .into_iter()
                .flatten()
                .filter_map(|user| user.get("_docID").and_then(|id| id.as_str()))
            {
                seen.entry(id.to_owned()).or_insert(now);
            }
            edge::testing::edge().sleep(WRITER_POLL_INTERVAL).await;
        }
        seen
    };
    let (issued, seen) = futures::future::join(write, watch).await;
    let wall = start.elapsed();
    let after = thread_cpu();

    let mut latencies: Vec<Duration> = issued
        .into_iter()
        .flatten()
        .map(|(id, at)| seen[&id].saturating_duration_since(at))
        .collect();
    latencies.sort();
    let threads = after
        .into_iter()
        .filter_map(|(key, name, cpu)| {
            let base = before
                .iter()
                .find(|(k, _, _)| *k == key)
                .map_or(Duration::ZERO, |(_, _, cpu)| *cpu);
            let used = cpu.saturating_sub(base);
            (!used.is_zero()).then_some((name, used))
        })
        .collect();

    shutdown_nodes(&sender, &receiver).await;
    WriterRun {
        latencies,
        wall,
        threads,
    }
}

/// The latency at percentile `p` (0 to 100) of sorted `latencies`.
fn percentile(latencies: &[Duration], p: usize) -> Duration {
    let rank = (latencies.len() * p).div_ceil(100).max(1);
    latencies[rank - 1]
}

/// A thread's name without its trailing `-<index>`, so a pool's threads group.
fn thread_group(name: &str) -> &str {
    match name.rsplit_once('-') {
        Some((group, index)) if index.bytes().all(|b| b.is_ascii_digit()) => group,
        _ => name,
    }
}

/// Measures replication latency (p50/p99 per document) and where the CPU goes, at 1 to
/// 64 concurrent writers, across [`WRITER_DOC_COUNTS`].
///
/// Each run prints the CPU each named thread group used during it, its busiest thread
/// and that thread's share of the run's wall time. pinc runs each node's endpoint on one
/// thread of that node's edge (`Edge::spawn_pinned`, a `defra-node-edge-<n>` thread).
/// The edge's other threads carry other work too, so the busiest `defra-node-edge`
/// thread bounds the endpoint's CPU from above rather than naming it.
#[test]
#[ignore = "benchmark: spins up two networked nodes per writer count and size"]
fn bench_concurrent_writers() {
    edge::testing::edge()
        .block_on(async {
            println!("concurrent writers (poll resolution {WRITER_POLL_INTERVAL:?})");
            for &doc_count in WRITER_DOC_COUNTS {
                for &writers in WRITER_COUNTS {
                    let run = measure_writers(writers, doc_count).await;
                    println!(
                        "docs={doc_count:<4} writers={writers:<3} wall={:>9.2?} p50={:>9.2?} p99={:>9.2?}",
                        run.wall,
                        percentile(&run.latencies, 50),
                        percentile(&run.latencies, 99),
                    );
                    let mut groups = std::collections::BTreeMap::<&str, (Duration, Duration)>::new();
                    for (name, cpu) in &run.threads {
                        let group = groups.entry(thread_group(name)).or_default();
                        group.0 += *cpu;
                        group.1 = group.1.max(*cpu);
                    }
                    for (group, (total, busiest)) in groups {
                        if total * 100 < run.wall {
                            continue;
                        }
                        println!(
                            "    {group:<28} cpu={total:>9.2?} busiest={busiest:>9.2?} ({:.0}% of wall)",
                            100.0 * busiest.as_secs_f64() / run.wall.as_secs_f64()
                        );
                    }
                }
            }
        })
        .unwrap()
}

/// Every thread of this process: a key that names it while it lives, its name and the
/// CPU time (user plus system) it has used.
#[cfg(target_os = "macos")]
#[allow(deprecated)] // libc's mach bindings; mach2 is not a dependency
fn thread_cpu() -> Vec<(u64, String, Duration)> {
    extern "C" {
        fn mach_port_deallocate(task: libc::mach_port_t, name: libc::mach_port_t) -> libc::c_int;
    }
    let mut out = Vec::new();
    // SAFETY: task_threads hands back `count` thread ports in memory this function
    // owns; each is read with thread_info into a buffer of the size it names, then
    // released, and the array is deallocated once.
    unsafe {
        let task = libc::mach_task_self();
        let mut threads: libc::thread_act_array_t = std::ptr::null_mut();
        let mut count: libc::mach_msg_type_number_t = 0;
        if libc::task_threads(task, &mut threads, &mut count) != libc::KERN_SUCCESS {
            return out;
        }
        for i in 0..count as usize {
            let port = *threads.add(i);
            let mut info: libc::thread_basic_info = std::mem::zeroed();
            let mut size = libc::THREAD_BASIC_INFO_COUNT;
            let read = libc::thread_info(
                port,
                libc::THREAD_BASIC_INFO as libc::thread_flavor_t,
                (&mut info as *mut libc::thread_basic_info).cast(),
                &mut size,
            );
            if read == libc::KERN_SUCCESS {
                let mut name = [0 as libc::c_char; 64];
                let thread = libc::pthread_from_mach_thread_np(port);
                if thread != 0 {
                    libc::pthread_getname_np(thread, name.as_mut_ptr(), name.len());
                }
                let name = std::ffi::CStr::from_ptr(name.as_ptr())
                    .to_string_lossy()
                    .into_owned();
                let time = |t: libc::time_value_t| {
                    Duration::new(t.seconds as u64, t.microseconds as u32 * 1_000)
                };
                out.push((
                    u64::from(port),
                    name,
                    time(info.user_time) + time(info.system_time),
                ));
            }
            mach_port_deallocate(task, port);
        }
        libc::vm_deallocate(
            task,
            threads as libc::vm_address_t,
            count as usize * std::mem::size_of::<libc::thread_act_t>(),
        );
    }
    out
}

/// Every thread of this process, from `/proc/self/task`.
#[cfg(target_os = "linux")]
fn thread_cpu() -> Vec<(u64, String, Duration)> {
    // SAFETY: sysconf only reads a constant of the system.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
        return Vec::new();
    };
    tasks
        .flatten()
        .filter_map(|task| {
            let tid = task.file_name().to_str()?.parse().ok()?;
            let name = std::fs::read_to_string(task.path().join("comm")).ok()?;
            let stat = std::fs::read_to_string(task.path().join("stat")).ok()?;
            // The fields after the parenthesised name; utime and stime are the 12th and
            // 13th of them.
            let mut fields = stat.rsplit_once(')')?.1.split_whitespace().skip(11);
            let utime: u64 = fields.next()?.parse().ok()?;
            let stime: u64 = fields.next()?.parse().ok()?;
            let cpu = Duration::from_millis((utime + stime) * 1_000 / ticks);
            Some((tid, name.trim().to_owned(), cpu))
        })
        .collect()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn thread_cpu() -> Vec<(u64, String, Duration)> {
    Vec::new()
}
