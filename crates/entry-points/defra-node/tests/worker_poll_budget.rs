//! Deterministic cooperative-yielding regression tests on a single-worker pool.
//!
//! Instead of asserting wall-clock `stuck_after` thresholds (which can flake on
//! loaded CI runners), each in-process workload runs on Worker 0 alongside a
//! sibling `workers::spawn_local` canary task spawned immediately before the
//! workload is polled. Because Worker 0 is single-threaded and cooperative, the
//! canary cannot advance until the workload yields; its tick count directly
//! measures cooperative scheduling turns handed to sibling tasks. For explicit
//! transactions, the canary counter is reset after `new_txn` and read before
//! `commit` so each measured phase is isolated to its own operation. For HTTP
//! `graphql_transactional`, the test asserts HTTP 200, exact row counts, and
//! Worker 0's monotonic poll counter advancing across multiple cooperative
//! slices per request.
//!
//! A `spawn_local` canary already sits in Worker 0's run queue, so it runs at
//! every yield; a request from outside the worker is taken from its inbox
//! only when the worker's turn ends. The test that submits from the test
//! thread measures that wait, which the turn slice bounds.

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crypto::Key;
use defra_core::signing::{SigningConfig, SigningKeyType};
use defra_node::{Node, NodeBuilder};
use identity::{Identity as _, RawIdentity};
#[cfg(feature = "http")]
use serde_json::json;

fn single_worker_config() -> workers::Config {
    workers::Config::unplaced(1)
}

fn worker_polls(node: &Node) -> u64 {
    node.database()
        .pool()
        .expect("node has a worker pool")
        .stats()
        .workers
        .iter()
        .map(|w| w.polls)
        .sum()
}

/// Handle to reset/snapshot the sibling canary's turn counter around a
/// specific phase (e.g. isolating an explicit-txn scan from `new_txn`/`commit`).
struct CanaryWindow {
    ticks: Arc<AtomicUsize>,
}

impl CanaryWindow {
    fn reset(&self) {
        self.ticks.store(0, Ordering::Release);
    }

    fn turns(&self) -> usize {
        self.ticks.load(Ordering::Acquire)
    }
}

/// Runs `work` on Worker 0 alongside a sibling `spawn_local` canary task and
/// returns `(result, total_canary_turns)`. If `work` completes without yielding,
/// `canary_turns` is 0; each cooperative yield grants the sibling canary a turn.
async fn run_with_canary<T, F, Fut>(node: &Arc<Node>, work: F) -> (T, usize)
where
    T: Send + 'static,
    F: CanaryWork<T, Fut> + Send + 'static,
    Fut: Future<Output = T> + 'static,
{
    let pool = node
        .database()
        .pool()
        .expect("node has a worker pool")
        .clone();
    let node = Arc::clone(node);
    pool.submit(workers::Target::Worker(0), move || async move {
        let ticks = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let canary_ticks = Arc::clone(&ticks);
        let canary_done = Arc::clone(&done);
        let canary = workers::spawn_local(async move {
            while !canary_done.load(Ordering::Acquire) {
                canary_ticks.fetch_add(1, Ordering::Relaxed);
                workers::yield_now().await;
            }
        })
        .expect("spawn local canary on worker");

        let window = CanaryWindow {
            ticks: Arc::clone(&ticks),
        };
        let result = work(node, window).await;
        let turns = ticks.load(Ordering::Acquire);
        done.store(true, Ordering::Release);
        canary.await.expect("canary completed");
        (result, turns)
    })
    .await
    .expect("submit to worker 0")
    .await
    .expect("worker task completed")
}

/// The work [`run_with_canary`] runs on Worker 0 beside the canary: one call
/// that captures the node and the canary's window and produces its future.
trait CanaryWork<T, Fut>: FnOnce(Arc<Node>, CanaryWindow) -> Fut {}

impl<Work, T, Fut> CanaryWork<T, Fut> for Work where Work: FnOnce(Arc<Node>, CanaryWindow) -> Fut {}

fn generate_did() -> String {
    let key = crypto::generate_ed25519().unwrap();
    let identity = RawIdentity::from_ed25519(key).expect("valid identity");
    identity.did().unwrap().to_string()
}

fn register_node_identity() -> String {
    let key = crypto::generate_ed25519().unwrap();
    let identity = RawIdentity::from_ed25519(key.clone()).expect("valid identity");
    let did = identity.did().unwrap().to_string();
    let public_key_bytes = identity.public_key_bytes();
    defra_core::signing::store_identity(
        &did,
        SigningConfig {
            key_type: SigningKeyType::Ed25519,
            private_key_bytes: key.raw().to_vec(),
            public_key_bytes: public_key_bytes.clone(),
            public_key_hex: hex::encode(&public_key_bytes),
            remote_signer: None,
            signing_authorization: None,
        },
    )
    .expect("store identity");
    did
}

/// A job sent to a busy worker from outside waits for the worker's turn to
/// end, not for the long task: on one worker running a 3,000-doc COUNT that
/// yields every slice, each job submitted from the test thread runs within a
/// few of the COUNT's polls, where a turn bounded only by `run_batch` (64
/// polls) would hold it behind most of a turn. A zero `turn_slice` ends
/// every turn after its first poll, so the wait counts polls, not time.
#[test]
fn a_job_sent_from_outside_waits_for_the_turn_slice_not_the_run_batch() {
    workers::block_on_timeout(
        async {
            let dir = tempfile::tempdir().unwrap();
            let config = workers::Config {
                turn_slice: Duration::ZERO,
                ..single_worker_config()
            };
            let run_batch = config.run_batch as u64;
            let node = Arc::new(
                NodeBuilder::default()
                    .data_path(dir.path().to_str().unwrap())
                    .with_workers(config)
                    .build()
                    .await
                    .unwrap(),
            );
            node.add_collection("type Item { seq: Int title: String }")
                .await
                .unwrap();
            for batch in 0..15 {
                let inputs: Vec<String> = (0..200)
                    .map(|i| format!(r#"{{ seq: {}, title: "item" }}"#, batch * 200 + i))
                    .collect();
                let mutation = format!(
                    "mutation {{ create_Item(input: [{}]) {{ _docID }} }}",
                    inputs.join(", ")
                );
                let resp = node.anonymous().execute(&mutation).await;
                assert!(resp.errors.is_empty(), "{:?}", resp.errors);
            }

            let pool = node.database().pool().expect("a worker pool").clone();
            let done = Arc::new(AtomicBool::new(false));
            let count = {
                let (node, done) = (Arc::clone(&node), Arc::clone(&done));
                pool.submit(workers::Target::Worker(0), move || async move {
                    let resp = node.anonymous().execute("query { COUNT(Item: {}) }").await;
                    done.store(true, Ordering::Release);
                    resp
                })
                .await
                .expect("submit the COUNT")
            };
            // Each job reads the worker's poll count where it starts, so a
            // pause of the test thread after the job ran cannot inflate a
            // sample; only a pause between the reading below and the submit
            // can, and the median ignores that too. The loop keeps sampling
            // until the COUNT is done, so a short COUNT still gives samples.
            let mut waits = Vec::new();
            while !done.load(Ordering::Acquire) {
                let before = worker_polls(&node);
                let started = Arc::clone(&node);
                let polls_at_start = Arc::new(AtomicU64::new(0));
                let seen = Arc::clone(&polls_at_start);
                pool.submit(workers::Target::LeastLoaded, move || {
                    let started = Arc::clone(&started);
                    let seen = Arc::clone(&seen);
                    async move { seen.store(worker_polls(&started), Ordering::Release) }
                })
                .await
                .expect("submit a job")
                .await
                .expect("the job ran");
                waits.push(
                    polls_at_start
                        .load(Ordering::Acquire)
                        .saturating_sub(before),
                );
            }
            let resp = count.await.expect("the COUNT ran");
            assert!(resp.errors.is_empty(), "{:?}", resp.errors);
            assert!(
                waits.len() >= 10,
                "too few jobs ran during the COUNT to measure: {waits:?}"
            );
            waits.sort_unstable();
            let median = waits[waits.len() / 2];
            assert!(
                median < run_batch / 4,
                "a job waited {median} polls behind the COUNT (run_batch {run_batch}): {waits:?}"
            );

            let node = Arc::try_unwrap(node).ok().expect("sole node handle");
            node.shutdown().await.unwrap();
        },
        Duration::from_secs(120),
    )
    .expect("the test finished within its deadline");
}

#[test]
fn pooled_queries_backup_export_and_explicit_txn_yield_cooperatively() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let node = Arc::new(
            NodeBuilder::default()
                .data_path(dir.path().to_str().unwrap())
                // Only a node in development mode exports a backup.
                .with_development(true)
                .with_workers(single_worker_config())
                .build()
                .await
                .unwrap(),
        );

        node.add_collection(
            r#"
            type Item {
                seq: Int @index
                bucket: String @index
                category: String @index
                title: String
                payload: String
            }
            "#,
        )
        .await
        .unwrap();

        // Empty-collection backup export formatting (compact and pretty)
        let empty_compact = node.anonymous().export_backup(&[], false).await.unwrap();
        let empty_pretty = node.anonymous().export_backup(&[], true).await.unwrap();
        assert_eq!(empty_compact, r#"{"Item":[]}"#);
        assert_eq!(empty_pretty, "{\n\n  \"Item\": []\n}");

        // Batch creates (3000 docs in 15x200 batches): each 200-doc create yields multiple times.
        for batch in 0..15 {
            let mut inputs = Vec::with_capacity(200);
            for i in 0..200 {
                let seq = batch * 200 + i;
                inputs.push(format!(
                    r#"{{ seq: {seq}, bucket: "same", category: "cat-{}", title: "item-{seq}", payload: "{}" }}"#,
                    seq % 20,
                    "x".repeat(256)
                ));
            }
            let mutation = format!(
                "mutation {{ create_Item(input: [{}]) {{ _docID }} }}",
                inputs.join(", ")
            );
            let (resp, turns) = run_with_canary(&node, move |node, _| async move {
                node.anonymous().execute(&mutation).await
            })
            .await;
            assert!(resp.errors.is_empty(), "{:?}", resp.errors);
            assert!(
                turns >= 10,
                "200-doc batch create yielded only {turns} times (expected >= 10)"
            );
        }

        // Full scan, selective filter scan, unindexed sort, single equal-prefix
        // sort group, multi-group groupBy, single-large-group groupBy, top-level COUNT.
        let queries = [
            (
                "full scan",
                "query { Item { _docID seq category title payload } }",
            ),
            (
                "selective scan",
                r#"query { Item(filter: { title: { _eq: "does-not-exist" } }) { _docID title } }"#,
            ),
            (
                "unindexed sort",
                "query { Item(order: { title: DESC }) { _docID title } }",
            ),
            (
                "single equal-prefix sort group",
                "query { Item(order: [{ bucket: ASC }, { title: DESC }]) { _docID title } }",
            ),
            (
                "groupBy (20 groups)",
                "query { Item(groupBy: [category]) { category GROUP { _docID } } }",
            ),
            (
                "groupBy (1 large group of 3000)",
                "query { Item(groupBy: [bucket]) { bucket GROUP { _docID title } } }",
            ),
            ("top-level COUNT", "query { COUNT(Item: {}) }"),
        ];
        for (label, query) in queries {
            let (resp, turns) = run_with_canary(&node, move |node, _| async move {
                node.anonymous().execute(query).await
            })
            .await;
            assert!(resp.errors.is_empty(), "{label}: {:?}", resp.errors);
            assert!(
                turns >= 20,
                "{label} over 3000 docs yielded only {turns} times (expected >= 20)"
            );
        }

        // Compact and pretty backup export
        let (compact, compact_turns) = run_with_canary(&node, |node, _| async move {
            node.anonymous().export_backup(&[], false).await.unwrap()
        })
        .await;
        assert!(!compact.is_empty());
        assert!(
            compact_turns >= 20,
            "compact export_backup yielded only {compact_turns} times (expected >= 20)"
        );

        let (pretty, pretty_turns) = run_with_canary(&node, |node, _| async move {
            node.anonymous().export_backup(&[], true).await.unwrap()
        })
        .await;
        let compact_val: serde_json::Value = serde_json::from_str(&compact).unwrap();
        let pretty_val: serde_json::Value = serde_json::from_str(&pretty).unwrap();
        assert_eq!(compact_val, pretty_val);
        assert_eq!(compact_val["Item"].as_array().unwrap().len(), 3000);
        assert!(
            pretty.starts_with("{\n\n  \"Item\": [\n    {\n"),
            "pretty export_backup must preserve exact backup indentation"
        );
        assert!(
            pretty_turns >= 20,
            "pretty export_backup yielded only {pretty_turns} times (expected >= 20)"
        );

        // Explicit transaction: isolate canary turns strictly to the scan phase,
        // and separately to the filtered batch update phase (excluding new_txn/commit).
        let ((scan_turns, update_turns), _) = run_with_canary(&node, |node, canary| async move {
            let txn = node.anonymous().new_txn(false).await.unwrap();

            canary.reset();
            let resp = txn
                .execute("query { Item { _docID seq category title } }")
                .await;
            let scan_turns = canary.turns();
            assert!(resp.errors.is_empty(), "{:?}", resp.errors);
            assert_eq!(
                resp.data.unwrap()["Item"].as_array().unwrap().len(),
                3000,
                "explicit txn scan must return all 3000 docs"
            );

            canary.reset();
            let resp = txn
                .execute(r#"mutation { update_Item(filter: { category: { _eq: "cat-0" } }, input: { title: "updated" }) { _docID } }"#)
                .await;
            let update_turns = canary.turns();
            assert!(resp.errors.is_empty(), "{:?}", resp.errors);
            assert_eq!(
                resp.data.unwrap()["update_Item"].as_array().unwrap().len(),
                150,
                "explicit txn update must modify 150 docs"
            );

            txn.commit().await.unwrap();
            (scan_turns, update_turns)
        })
        .await;
        assert!(
            scan_turns >= 20,
            "explicit txn scan yielded only {scan_turns} times (expected >= 20)"
        );
        assert!(
            update_turns >= 15,
            "explicit txn filtered update yielded only {update_turns} times (expected >= 15)"
        );

        let node = Arc::try_unwrap(node).ok().expect("sole node handle");
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn schema_and_nac_setup_bursts_yield_cooperatively() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let did = register_node_identity();
        let node = Arc::new(
            NodeBuilder::default()
                .data_path(dir.path().to_str().unwrap())
                .with_node_identity_did(&did)
                .with_node_acp_enabled()
                .with_workers(single_worker_config())
                .build()
                .await
                .unwrap(),
        );

        let mut sdl = String::new();
        for t in 0..50 {
            sdl.push_str(&format!(
                "type Collection{t} {{ f0: String @index f1: String f2: Int @index f3: Boolean f4: String f5: String f6: Int f7: String }}\n"
            ));
        }
        let ((), schema_turns) = run_with_canary(&node, move |node, _| async move {
            node.add_collection(&sdl).await.unwrap();
        })
        .await;
        assert!(
            schema_turns >= 10,
            "50-type add_collection yielded only {schema_turns} times (expected >= 10)"
        );

        for _ in 0..39 {
            let agent = generate_did();
            node.add_nac_actor_relationship("admin", &agent)
                .await
                .unwrap();
        }
        let last_agent = generate_did();
        let ((), nac_turns) = run_with_canary(&node, move |node, _| async move {
            node.add_nac_actor_relationship("admin", &last_agent)
                .await
                .unwrap();
        })
        .await;
        assert!(
            nac_turns >= 20,
            "40th add_nac_actor_relationship refresh yielded only {nac_turns} times (expected >= 20)"
        );

        let node = Arc::try_unwrap(node).ok().expect("sole node handle");
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[cfg(feature = "http")]
#[test]
fn http_graphql_transactional_yields_cooperatively() {
    edge::testing::edge()
        .block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let node = NodeBuilder::default()
                .data_path(dir.path().to_str().unwrap())
                .enable_signing()
                .with_workers(single_worker_config())
                .with_http(defra_node::HttpConfig::with_listener(listener).unwrap())
                .build()
                .await
                .unwrap();

            node.add_collection(
                r#"
                type Event {
                    seq: Int @index
                    agent: String @index
                    payload: String
                }
                "#,
            )
            .await
            .unwrap();

            let client = net::http::Client::builder(edge::testing::edge())
                .no_proxy()
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap();

            for batch in 0..10 {
                let mut inputs = Vec::with_capacity(150);
                for i in 0..150 {
                    let seq = batch * 150 + i;
                    inputs.push(format!(
                        r#"{{ seq: {seq}, agent: "agent-{}", payload: "{}" }}"#,
                        seq % 10,
                        "p".repeat(128)
                    ));
                }
                let mutation = format!(
                    "mutation {{ create_Event(input: [{}]) {{ _docID }} }}",
                    inputs.join(", ")
                );
                let polls_before = worker_polls(&node);
                let http_resp = client
                    .post(format!("http://{address}/api/v0/graphql"))
                    .json(&json!({ "query": mutation }))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(http_resp.status().as_u16(), 200);
                let resp: serde_json::Value = http_resp.json().await.unwrap();
                assert!(resp["errors"].is_null(), "{resp}");
                assert_eq!(
                    resp["data"]["create_Event"]
                        .as_array()
                        .unwrap_or_else(|| panic!("unexpected create_Event response: {resp}"))
                        .len(),
                    150
                );
                let delta_polls = worker_polls(&node) - polls_before;
                assert!(
                    delta_polls >= 15,
                    "HTTP graphql_transactional 150-doc signed create ran in only {delta_polls} polls (expected >= 15)"
                );
            }

            let polls_before = worker_polls(&node);
            let http_resp = client
                .post(format!("http://{address}/api/v0/graphql"))
                .json(&json!({ "query": "query { Event { _docID seq agent payload } }" }))
                .send()
                .await
                .unwrap();
            assert_eq!(http_resp.status().as_u16(), 200);
            let resp: serde_json::Value = http_resp.json().await.unwrap();
            assert!(resp["errors"].is_null(), "{resp}");
            assert_eq!(
                resp["data"]["Event"].as_array().unwrap().len(),
                1500,
                "HTTP graphql_transactional scan must return all 1500 rows"
            );
            let delta_polls = worker_polls(&node) - polls_before;
            assert!(
                delta_polls >= 20,
                "HTTP graphql_transactional 1500-doc scan ran in only {delta_polls} polls (expected >= 20)"
            );

            node.shutdown().await.unwrap();
        })
        .unwrap();
}
