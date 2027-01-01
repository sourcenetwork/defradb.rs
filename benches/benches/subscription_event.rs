//! What one subscription event costs the node, on a document with a short and
//! a long history (#3710).
//!
//! ```text
//! cargo bench -p benches --bench subscription_event
//! ```
//!
//! A subscriber's event runs its subscription again as a query scoped to the
//! event's document and CID ([`query::subscription::subscription_to_scoped_query`]),
//! the query the HTTP and FFI streams run per update. This runs that query
//! on an embedded on-disk signing node with node access control, as the
//! node's owner, for:
//!
//! - `commits_event`: `subscription { _commits(limit: 1) { docID } }`;
//! - `collection_event`: `subscription { Doc(limit: 1) { _docID objectId } }`;
//! - `commits_above_height`: the per-object catch-up read, `_commits` by
//!   `docID` above the document's height, which matches nothing.
//!
//! Each against the head of a document updated 10 and 1,600 times
//! (`DEFRA_SUBSCRIPTION_BENCH_HISTORY`, comma-separated), in a schema of 80
//! other collections (`DEFRA_SUBSCRIPTION_BENCH_OTHER_COLLECTIONS`), since a
//! node serves an application's whole schema; 300 runs
//! (`DEFRA_SUBSCRIPTION_BENCH_EVENTS`) per repetition, 3 repetitions
//! (`DEFRA_SUBSCRIPTION_BENCH_REPETITIONS`). CPU is the whole process's user
//! and system time divided by the runs, which is what a server's `ps` shows
//! for them.

use std::time::{Duration, Instant};

use defra_core::signing::{SigningConfig, SigningKeyType};
use defra_node::Node;
use defra_perf::emit::{Family, Group, Row, Trust};
use defra_perf::measure::{median, min_max, percentile_ms, process_cpu_time};
use identity::{Did, Identity as _, RawIdentity};
use query::QueryRequest;

mod common;

const SDL: &str = "type Doc { objectId: String @index workspaceId: String @index \
                   collabType: Int state: Blob }";

const COMMITS_SUBSCRIPTION: &str = "subscription { _commits(limit: 1) { docID } }";
const COLLECTION_SUBSCRIPTION: &str = "subscription { Doc(limit: 1) { _docID objectId } }";

/// What one shape runs against the document `doc` at head `cid`, height `height`.
fn shape_query(shape: &str, doc: &str, cid: &str, height: u64) -> String {
    let scoped = |subscription| {
        query::subscription::subscription_to_scoped_query(subscription, doc, Some(cid), None)
            .expect("the subscription scopes")
    };
    match shape {
        "commits_event" => scoped(COMMITS_SUBSCRIPTION),
        "collection_event" => scoped(COLLECTION_SUBSCRIPTION),
        "commits_above_height" => format!(
            r#"query {{ _commits(docID: "{doc}", filter: {{fieldName: {{_eq: "state"}}, height: {{_gt: {height}}}}}, limit: 50, order: {{height: ASC}}) {{ cid height delta }} }}"#
        ),
        other => unreachable!("unknown shape {other}"),
    }
}

const SHAPES: [&str; 3] = ["commits_event", "collection_event", "commits_above_height"];

struct Fixture {
    node: Node,
    owner: Did,
    _directory: tempfile::TempDir,
    doc: String,
    cid: String,
    height: u64,
}

/// The request a subscriber's event runs: its own identity, as a bearer
/// token gives the node.
fn request(owner: &Did, query: &str) -> QueryRequest {
    QueryRequest::new(query).with_identity(Some(owner.clone()))
}

async fn execute(node: &Node, owner: &Did, query: String) -> serde_json::Value {
    let response = node.execute_request(request(owner, &query)).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    serde_json::to_value(response.data).unwrap()
}

/// The owner's DID, with its signing identity stored for the node to use.
fn owner() -> Did {
    let owner = RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
    let did = owner.did().unwrap();
    let public = owner.public_key_bytes();
    defra_core::signing::store_identity(
        did.as_str(),
        SigningConfig {
            key_type: SigningKeyType::Ed25519,
            private_key_bytes: owner.private_key_bytes(),
            public_key_bytes: public.clone(),
            public_key_hex: hex::encode(public),
            remote_signer: None,
            signing_authorization: None,
        },
    )
    .expect("the store takes the identity");
    did
}

/// A signing node with node access control, owned by the identity every
/// request acts as, holding one document updated `updates` times after its
/// create.
async fn fixture(updates: usize, others: usize) -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner();
    let node = Node::builder()
        .data_path(directory.path())
        .enable_signing()
        .with_node_identity_did(owner.as_str())
        .with_node_acp_enabled()
        .build()
        .await
        .unwrap();
    // A node serves an application's whole schema, not one collection.
    let sdl: String = std::iter::once(SDL.to_string())
        .chain((0..others).map(|other| format!("type Other{other} {{ name: String }}")))
        .collect::<Vec<_>>()
        .join("\n");
    node.with_identity(owner.clone())
        .add_collection(&sdl)
        .await
        .unwrap();
    let created = execute(
        &node,
        &owner,
        r#"mutation { add_Doc(input: {objectId: "o-1", workspaceId: "w-1", collabType: 0, state: "00"}) { _docID } }"#
            .to_string(),
    )
    .await;
    let doc = created
        .pointer("/add_Doc/0/_docID")
        .and_then(|id| id.as_str())
        .unwrap_or_else(|| panic!("no docID in {created}"))
        .to_owned();
    for update in 1..=updates {
        execute(
            &node,
            &owner,
            format!(
                r#"mutation {{ update_Doc(docID: "{doc}", input: {{collabType: {update}, state: "{update:04x}"}}) {{ _docID }} }}"#
            ),
        )
        .await;
    }
    let head = execute(
        &node,
        &owner,
        format!(r#"query {{ Doc(docID: "{doc}") {{ _version {{ cid height }} }} }}"#),
    )
    .await;
    let version = head
        .pointer("/Doc/0/_version/0")
        .unwrap_or_else(|| panic!("no version in {head}"));
    Fixture {
        cid: version["cid"].as_str().unwrap().to_owned(),
        height: version["height"]
            .as_u64()
            .unwrap_or_else(|| panic!("no height in {version}")),
        doc,
        node,
        owner,
        _directory: directory,
    }
}

/// CPU and wall time per run of `query`, over `events` runs.
async fn sample(node: &Node, owner: &Did, query: &str, events: usize) -> (f64, Vec<Duration>) {
    let mut latencies = Vec::with_capacity(events);
    let cpu = process_cpu_time().expect("process CPU time");
    for _ in 0..events {
        let sent = Instant::now();
        let response = node.execute_request(request(owner, query)).await;
        latencies.push(sent.elapsed());
        assert!(response.errors.is_empty(), "{:?}", response.errors);
    }
    let spent = process_cpu_time().unwrap() - cpu;
    (spent.as_secs_f64() * 1000.0 / events as f64, latencies)
}

fn main() {
    let histories = common::counts("DEFRA_SUBSCRIPTION_BENCH_HISTORY", "10,1600");
    let events = common::positive("DEFRA_SUBSCRIPTION_BENCH_EVENTS", 300);
    let repetitions = common::positive("DEFRA_SUBSCRIPTION_BENCH_REPETITIONS", 3);
    let others = std::env::var("DEFRA_SUBSCRIPTION_BENCH_OTHER_COLLECTIONS")
        .map_or(80, |value| value.parse().expect("a collection count"));
    let guard = common::load_guard();
    let runtime = common::server_edge(workers::Placement::default());
    let edge = runtime.edge().clone();

    let mut family = Family::new(
        "Subscription event cost",
        format!(
            "One subscription event's scoped query on an embedded on-disk node, against the head of one document; {events} runs per repetition, {repetitions} repetitions. CPU is the process's user and system time per run."
        ),
    )
    .trust(if guard.passed {
        Trust::Clean
    } else {
        Trust::Contaminated
    });
    let mut groups: Vec<[Group; 2]> = SHAPES
        .iter()
        .map(|shape| {
            [
                Group::lower_better(format!("{shape} CPU"), "ms/event").over("updates"),
                Group::lower_better(format!("{shape} latency p50"), "ms").over("updates"),
            ]
        })
        .collect();
    for &history in &histories {
        let measured = edge
            .block_on(async {
                let fixture = fixture(history, others).await;
                let mut measured = Vec::with_capacity(SHAPES.len());
                for shape in SHAPES {
                    let query = shape_query(shape, &fixture.doc, &fixture.cid, fixture.height);
                    // One untimed pass warms the caches the timed ones read.
                    sample(&fixture.node, &fixture.owner, &query, events.min(50)).await;
                    let (mut cpu, mut p50) = (Vec::new(), Vec::new());
                    for repetition in 0..repetitions {
                        let (cpu_ms, latencies) =
                            sample(&fixture.node, &fixture.owner, &query, events).await;
                        let p50_ms = percentile_ms(&latencies, 50);
                        println!(
                            "{}",
                            serde_json::json!({
                                "subscription_event_sample": {
                                    "shape": shape,
                                    "updates": history,
                                    "height": fixture.height,
                                    "repetition": repetition,
                                    "cpu_ms_per_event": cpu_ms,
                                    "p50_ms": p50_ms,
                                }
                            })
                        );
                        cpu.push(cpu_ms);
                        p50.push(p50_ms);
                    }
                    measured.push([cpu, p50]);
                }
                fixture.node.shutdown().await.unwrap();
                measured
            })
            .unwrap();
        for (shape_groups, shape_samples) in groups.iter_mut().zip(measured) {
            for (group, mut samples) in shape_groups.iter_mut().zip(shape_samples) {
                let (lo, hi) = min_max(&samples);
                group.rows.push(
                    Row::new(history.to_string(), median(&mut samples))
                        .range(lo, hi)
                        .at(history as f64),
                );
            }
        }
    }
    for group in groups.into_iter().flatten() {
        family = family.group(group);
    }
    family.emit("subscription_event");
    runtime.shutdown().unwrap();
}
