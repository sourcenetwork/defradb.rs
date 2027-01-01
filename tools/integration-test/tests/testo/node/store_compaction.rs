//! A node compacts its store when it has been quiet and as it closes, and
//! the compaction changes no document, version or signed block. The store of
//! every node here keeps its tables in level 0, the shape of a store the
//! engine's own compaction has not reached, so the superseded data of a
//! rewritten document is still on disk until the node compacts.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use defra_node::{Node, SigningKey};
use integration_test::actions::{AddCollection, AddDoc, NewNode, Request, Restart};
use integration_test::scenario::Text;
use integration_test::test_case::State;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde::Serialize;
use serde_json::json;
use serde_json::Value;
use storage::{CompactionCounts, CompactionWatch, CountsReached, RegolithStore};
use telemetry::StorageEvent;
use testo::prelude::*;

/// Documents a scenario writes.
const MEMORIES: usize = 240;
/// Rewrites of every document.
const REWRITES: usize = 8;
/// Idle period of the nodes under test.
const IDLE: Duration = Duration::from_secs(1);
/// Idle period of a node that is written to without a pause: far longer than
/// any pause a loaded machine puts between two writes.
const BUSY_IDLE: Duration = Duration::from_secs(5);
/// What a scenario waits for the node to act.
const PATIENCE: Duration = Duration::from_secs(60);

const SIGNING_KEY: [u8; 32] = [7; 32];

const CONTENTS: &str = r#"{
    Memory(order: {n: ASC}) { _docID n text embedding }
    _commits {
        cid
        fieldName
        height
        heads { cid }
        links { cid }
        signature { type identity }
    }
}"#;

fn node_at(dir: &Path, idle: Duration, close: Duration) -> impl std::future::Future<Output = Node> {
    // A small write buffer, so the store flushes as it is written, and an L0
    // trigger the writes never reach: the engine's own compaction has not
    // got to what the workload rewrote, as on a long-running node.
    let tuning = storage::StoreTuning {
        memory_budget_bytes: Some(16 << 20),
        block_cache_bytes: Some(2 << 20),
        write_buffer_bytes: Some(1 << 20),
    };
    let mut options = tuning
        .options_for_profile(storage::StoreProfile::Server)
        .unwrap();
    options.engine = options
        .engine
        .l0_compaction_trigger(64)
        .level0_slowdown_writes_trigger(128)
        .level0_stop_writes_trigger(256);
    let builder = integration_test::node_builder()
        .data_path(dir)
        .with_signing_key(SigningKey::Secp256k1(SIGNING_KEY.to_vec()))
        .with_regolith_options(options)
        .with_compact_idle_after(idle)
        .with_compact_on_close_budget(close);
    async move { builder.build().await.unwrap() }
}

async fn query(node: &Node, request: &str) -> Value {
    let response = node.execute(request).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    response.data.expect("query result")
}

fn text(round: usize, n: usize) -> String {
    format!("round {round} of memory {n}: ").repeat(40)
}

fn embedding(round: usize, n: usize) -> Vec<f32> {
    (0..96)
        .map(|i| ((round * 31 + n * 7 + i) % 100) as f32 / 100.0)
        .collect()
}

/// Writes the memories, rewrites each of them, and deletes every third.
async fn write_and_rewrite(node: &Node) {
    node.add_collection("type Memory { n: Int @index text: String embedding: [Float32!] }")
        .await
        .unwrap();
    let mut created = Vec::new();
    for n in 0..MEMORIES {
        let id = query(
            node,
            &format!(
                r#"mutation {{ add_Memory(input: {{n: {n}, text: "{}", embedding: {:?}}}) {{ _docID }} }}"#,
                text(0, n),
                embedding(0, n)
            ),
        )
        .await["add_Memory"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_string();
        created.push(id);
    }
    for round in 1..=REWRITES {
        for (n, id) in created.iter().enumerate() {
            query(
                node,
                &format!(
                    r#"mutation {{ update_Memory(docID: "{id}", input: {{text: "{}", embedding: {:?}}}) {{ _docID }} }}"#,
                    text(round, n),
                    embedding(round, n)
                ),
            )
            .await;
        }
    }
    for id in created.iter().step_by(3) {
        query(
            node,
            &format!(r#"mutation {{ delete_Memory(docID: "{id}") {{ _docID }} }}"#),
        )
        .await;
    }
}

fn store(node: &Node) -> &RegolithStore {
    node.database()
        .store()
        .downcast_ref::<RegolithStore>()
        .expect("an on-disk regolith store")
}

/// The bytes of every file under `dir`.
fn disk_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let meta = entry.metadata().unwrap();
            if meta.is_dir() {
                disk_bytes(&entry.path())
            } else {
                meta.len()
            }
        })
        .sum()
}

/// Waits, under [`PATIENCE`], for a store's compaction counts to be ones
/// `until` accepts, and returns them. The store signals each count it
/// moves, so the wait is a wake-up, not a poll.
async fn compactions<F>(watch: &CompactionWatch, what: &str, until: F) -> CompactionCounts
where
    F: CountsReached,
{
    workers::timeout(PATIENCE, watch.until(until))
        .await
        .unwrap_or_else(|_| panic!("no {what} within {PATIENCE:?}"))
}

/// How many times the process reported `event`. The count is the process's,
/// not the node's, so a scenario asserts it grew by at least what it did.
fn events(event: StorageEvent) -> u64 {
    telemetry::storage_event_count(event)
}

/// Rewrites every memory still stored, `rounds` more times.
async fn rewrite_all(node: &Node, first_round: usize, rounds: usize) {
    let stored = query(node, "{ Memory { _docID n } }").await;
    for round in first_round..first_round + rounds {
        for memory in stored["Memory"].as_array().unwrap() {
            let id = memory["_docID"].as_str().unwrap();
            let n = memory["n"].as_u64().unwrap() as usize;
            query(
                node,
                &format!(
                    r#"mutation {{ update_Memory(docID: "{id}", input: {{text: "{}", embedding: {:?}}}) {{ _docID }} }}"#,
                    text(round, n),
                    embedding(round, n)
                ),
            )
            .await;
        }
    }
}

/// What every scenario reads back: the documents and the signed history.
async fn contents(node: &Node) -> Value {
    let mut data = query(node, CONTENTS).await;
    data["_commits"]
        .as_array_mut()
        .unwrap()
        .sort_by(|a, b| a["cid"].as_str().cmp(&b["cid"].as_str()));
    data
}

/// Every signed commit of `contents` still verifies against the node's key.
async fn assert_signatures_verify(node: &Node, contents: &Value) {
    let public = ::identity::RawIdentity::from_bytes(::identity::KeyType::Secp256k1, &SIGNING_KEY)
        .unwrap()
        .public_key_bytes();
    let key = hex::encode(public);
    let signed: Vec<_> = contents["_commits"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|commit| !commit["signature"].is_null())
        .collect();
    assert!(!signed.is_empty(), "the history is signed");
    for commit in signed {
        node.verify_block_signature(
            commit["cid"].as_str().unwrap(),
            &key,
            crypto::KeyType::Secp256k1,
        )
        .await
        .unwrap();
    }
}

/// Asserts `after` is at most nine tenths of `before`.
fn assert_shrank(what: &str, before: u64, after: u64) {
    assert!(
        after * 10 <= before * 9,
        "{what}: {before} bytes before, {after} after"
    );
}

/// Writes the memories into a node that never compacts, closes it as it is,
/// and returns what it reads back. The store left in `dir` has the superseded
/// data of every rewrite on disk, and nothing in the scenarios that open it
/// next races the writes.
async fn write_without_compacting(dir: &Path) -> Value {
    let node = node_at(dir, Duration::ZERO, Duration::ZERO).await;
    write_and_rewrite(&node).await;
    let written = contents(&node).await;
    node.shutdown().await.unwrap();
    drop(node);
    written
}

#[derive(Clone, Debug, Serialize)]
struct IdleCompaction;

impl Action for IdleCompaction {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let dir = tempfile::tempdir().unwrap();
        state.block_on(async {
            let before = write_without_compacting(dir.path()).await;
            let big = disk_bytes(dir.path());
            let started = events(StorageEvent::StoreCompactionStarted);
            let completed = events(StorageEvent::StoreCompactionCompleted);
            // Nothing writes to the node that opens it: it compacts once it
            // has been quiet for an idle period, whole, and once.
            let node = node_at(dir.path(), IDLE, Duration::ZERO).await;
            let watch = store(&node).compaction_watch();
            let counts = compactions(&watch, "idle compaction", |c| c.completed == 1).await;
            assert_eq!((counts.started, counts.interrupted), (1, 0));
            assert!(events(StorageEvent::StoreCompactionStarted) > started);
            assert!(events(StorageEvent::StoreCompactionCompleted) > completed);
            assert_shrank("an idle compaction", big, disk_bytes(dir.path()));
            assert_eq!(contents(&node).await, before);
            assert_signatures_verify(&node, &before).await;
            // Nothing was written since: the store is not due again.
            assert!(!store(&node).compaction_due());
            // Written to again, it is, and the node compacts it once more. A
            // pause between two writes may start a compaction the next write
            // interrupts, so this one counts the compactions that completed.
            rewrite_all(&node, REWRITES + 1, 6).await;
            let counts = compactions(&watch, "second compaction", |c| c.completed >= 2).await;
            assert!(counts.started >= 2);
            let after = contents(&node).await;
            assert_signatures_verify(&node, &after).await;
            node.shutdown().await.unwrap();
        });
    }
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction.idle")]
fn an_idle_node_compacts_its_store_and_reads_the_same_data() {
    testo::action::execute::<State, IdleCompaction, IdleCompaction>(
        State::default(),
        &[ActionInstance::Sync(IdleCompaction)],
    );
}

#[derive(Clone, Debug, Serialize)]
struct KeepsWriting;

impl Action for KeepsWriting {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let dir = tempfile::tempdir().unwrap();
        state.block_on(async {
            write_without_compacting(dir.path()).await;
            let node = node_at(dir.path(), BUSY_IDLE, Duration::ZERO).await;
            let watch = store(&node).compaction_watch();
            let id = query(&node, "{ Memory(limit: 1, filter: {n: {_eq: 1}}) { _docID } }").await
                ["Memory"][0]["_docID"]
                .as_str()
                .unwrap()
                .to_string();
            // Two idle periods of back-to-back writes.
            let until = Instant::now() + BUSY_IDLE * 2;
            let mut tick = 0;
            while Instant::now() < until {
                query(
                    &node,
                    &format!(
                        r#"mutation {{ update_Memory(docID: "{id}", input: {{text: "tick {tick}"}}) {{ _docID }} }}"#
                    ),
                )
                .await;
                assert_eq!(watch.counts().started, 0, "a compaction began under writes");
                tick += 1;
            }
            // The writes stop, and the compaction follows.
            let counts = compactions(&watch, "compaction once the writes stopped", |c| {
                c.completed == 1
            })
            .await;
            assert_eq!((counts.started, counts.interrupted), (1, 0));
            node.shutdown().await.unwrap();
        });
    }
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction.writes")]
fn a_node_that_keeps_writing_is_not_compacted() {
    testo::action::execute::<State, KeepsWriting, KeepsWriting>(
        State::default(),
        &[ActionInstance::Sync(KeepsWriting)],
    );
}

#[derive(Clone, Debug, Serialize)]
struct CleanClose;

impl Action for CleanClose {
    type TState = State;

    fn execute(&self, state: &mut State) {
        // The same writes, closed twice: once with no budget to compact, once
        // with room to.
        let closed = |budget: Duration| {
            let dir = tempfile::tempdir().unwrap();
            let (before, after, counts) = state.block_on(async {
                let node = node_at(dir.path(), Duration::ZERO, budget).await;
                write_and_rewrite(&node).await;
                let before = contents(&node).await;
                let watch = store(&node).compaction_watch();
                node.shutdown().await.unwrap();
                drop(node);
                (
                    before,
                    contents_after_restart(dir.path()).await,
                    watch.counts(),
                )
            });
            assert_eq!(after, before, "the data reads the same after a restart");
            (disk_bytes(dir.path()), counts)
        };
        let (uncompacted, none) = closed(Duration::ZERO);
        assert_eq!(none.started, 0, "a close with no budget compacted");
        let completed = events(StorageEvent::StoreCompactionCompleted);
        let (compacted, counts) = closed(PATIENCE);
        assert_eq!(
            (counts.started, counts.completed, counts.interrupted),
            (1, 1, 0)
        );
        assert!(events(StorageEvent::StoreCompactionCompleted) > completed);
        assert_shrank("a clean close", uncompacted, compacted);
    }
}

/// Opens the store at `dir` again and reads it back, signatures checked.
async fn contents_after_restart(dir: &Path) -> Value {
    let node = node_at(dir, Duration::ZERO, Duration::ZERO).await;
    let data = contents(&node).await;
    assert_signatures_verify(&node, &data).await;
    node.shutdown().await.unwrap();
    data
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction.close")]
fn a_clean_close_compacts_the_store_within_its_budget() {
    testo::action::execute::<State, CleanClose, CleanClose>(
        State::default(),
        &[ActionInstance::Sync(CleanClose)],
    );
}

#[derive(Clone, Debug, Serialize)]
struct CompactStoreClose;

impl Action for CompactStoreClose {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let dir = tempfile::tempdir().unwrap();
        state.block_on(async {
            write_without_compacting(dir.path()).await;
            let node = node_at(dir.path(), IDLE, PATIENCE).await;
            let watch = store(&node).compaction_watch();
            compactions(&watch, "idle compaction", |c| c.completed == 1).await;
            node.shutdown().await.unwrap();
            let counts = watch.counts();
            assert_eq!(
                (counts.started, counts.completed),
                (1, 1),
                "a store the idle compaction left compact was compacted again as it closed"
            );
        });
    }
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction.close")]
fn a_close_leaves_a_compact_store_alone() {
    testo::action::execute::<State, CompactStoreClose, CompactStoreClose>(
        State::default(),
        &[ActionInstance::Sync(CompactStoreClose)],
    );
}

#[derive(Clone, Debug, Serialize)]
struct BudgetRunsOut;

impl Action for BudgetRunsOut {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let dir = tempfile::tempdir().unwrap();
        state.block_on(async {
            let written = write_without_compacting(dir.path()).await;
            let interrupted = events(StorageEvent::StoreCompactionInterrupted);
            // A budget of a nanosecond is spent before the first slice starts.
            let node = node_at(dir.path(), Duration::ZERO, Duration::from_nanos(1)).await;
            let watch = store(&node).compaction_watch();
            node.shutdown().await.unwrap();
            drop(node);
            let counts = watch.counts();
            assert_eq!(
                (counts.started, counts.completed, counts.interrupted),
                (1, 0, 1)
            );
            assert!(events(StorageEvent::StoreCompactionInterrupted) > interrupted);
            // The close that ran out of budget lost nothing.
            assert_eq!(contents_after_restart(dir.path()).await, written);
        });
    }
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction.close")]
fn a_close_whose_budget_runs_out_reports_an_interrupted_compaction() {
    testo::action::execute::<State, BudgetRunsOut, BudgetRunsOut>(
        State::default(),
        &[ActionInstance::Sync(BudgetRunsOut)],
    );
}

#[derive(Clone, Debug, Serialize)]
struct InMemoryNode;

impl Action for InMemoryNode {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(async {
            // No data path: the node's store lives in memory, with nothing on
            // disk to compact, however much is written and whatever the periods.
            let node = integration_test::node_builder()
                .with_compact_idle_after(IDLE)
                .with_compact_on_close_budget(PATIENCE)
                .build()
                .await
                .unwrap();
            write_and_rewrite(&node).await;
            let observer = store(&node).clone();
            assert!(!observer.compaction_due());
            node.shutdown().await.unwrap();
            assert_eq!(observer.compaction_counts().started, 0);
        });
    }
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction.idle")]
fn an_in_memory_node_is_never_compacted() {
    testo::action::execute::<State, InMemoryNode, InMemoryNode>(
        State::default(),
        &[ActionInstance::Sync(InMemoryNode)],
    );
}

#[derive(Clone, Debug, Serialize)]
struct WipeOnShutdown;

impl Action for WipeOnShutdown {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let dir = tempfile::tempdir().unwrap();
        state.block_on(async {
            write_without_compacting(dir.path()).await;
            let node = node_at(dir.path(), Duration::ZERO, PATIENCE).await;
            assert!(
                store(&node).compaction_due(),
                "there is something to compact"
            );
            let watch = store(&node).compaction_watch();
            // The store is about to be wiped: no time goes on compacting it.
            Arc::new(node).shutdown_and_wipe().await.unwrap();
            assert_eq!(watch.counts().started, 0);
        });
    }
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction.close")]
fn a_node_shut_down_to_wipe_its_store_does_not_compact_it() {
    testo::action::execute::<State, WipeOnShutdown, WipeOnShutdown>(
        State::default(),
        &[ActionInstance::Sync(WipeOnShutdown)],
    );
}

#[derive(Clone, Debug, Serialize)]
struct ExplicitTransactions;

impl Action for ExplicitTransactions {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let dir = tempfile::tempdir().unwrap();
        state.block_on(async {
            let node = node_at(dir.path(), Duration::ZERO, Duration::ZERO).await;
            node.add_collection("type Memory { n: Int text: String }")
                .await
                .unwrap();
            let writes = || store(&node).committed_writes();
            let add = |n: u32| {
                format!(r#"mutation {{ add_Memory(input: {{n: {n}, text: "x"}}) {{ _docID }} }}"#)
            };

            // The idle period starts over when a write commits, not when one
            // is made: a transaction that writes and is discarded leaves the
            // store as it was.
            let before = writes();
            let discarded = node.new_txn(false).await.unwrap();
            assert!(discarded.execute(&add(1)).await.errors.is_empty());
            discarded.discard().await.unwrap();
            assert_eq!(writes(), before, "a discarded transaction wrote");

            // Nor has one that is still open.
            let open = node.new_txn(false).await.unwrap();
            assert!(open.execute(&add(2)).await.errors.is_empty());
            assert_eq!(writes(), before, "an open transaction wrote");
            open.commit().await.unwrap();
            assert!(writes() > before, "a committed transaction did not write");
            node.shutdown().await.unwrap();
        });
    }
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction.writes")]
fn only_a_committed_transaction_counts_as_a_write() {
    testo::action::execute::<State, ExplicitTransactions, ExplicitTransactions>(
        State::default(),
        &[ActionInstance::Sync(ExplicitTransactions)],
    );
}

/// The CLI flags the harness parses reach the node it builds, rather than
/// being dropped with the argument list.
#[derive(Clone, Debug, Serialize)]
struct CompactionFlagsReachNode;

impl Action for CompactionFlagsReachNode {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.client_type = Some(ClientType::InProcess);
        let new_node = NewNode {
            start_args: ["--compact-idle-secs", "1", "--compact-on-close-secs", "30"]
                .map(Text::from)
                .to_vec(),
            ..Default::default()
        };
        integration_test::scenario::execute(&new_node, state);
        let node = state
            .node_on(integration_test::scenario::DEFAULT_NODE)
            .unwrap();
        let options = node.database().options();
        assert_eq!(options.compact_idle_after(), Some(Duration::from_secs(1)));
        assert_eq!(
            options.compact_on_close_budget(),
            Some(Duration::from_secs(30))
        );
        state.block_on(node.shutdown()).unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction.config")]
fn the_compaction_flags_reach_the_node_options() {
    testo::action::execute::<State, CompactionFlagsReachNode, CompactionFlagsReachNode>(
        State::default(),
        &[ActionInstance::Sync(CompactionFlagsReachNode)],
    );
}

/// The node a client starts with the compaction flags: a short idle period,
/// so an idle compaction runs while the scenario waits on nothing in
/// particular, and a close budget, so the restart compacts.
#[test]
#[mantra_macros::req_test("defra.storage.compaction.config")]
fn a_node_started_with_the_compaction_flags_keeps_its_documents_across_a_restart() {
    let users = || -> integration_test::actions::Actions {
        Request {
            request: "query { User { name } }".into(),
            expected_data: json!({ "User": [{ "name": "Shahzad" }] }),
            ..Default::default()
        }
        .into()
    };
    let actions = vec![
        NewNode {
            database_dir: Some("compacting".into()),
            start_args: ["--compact-idle-secs", "1", "--compact-on-close-secs", "30"]
                .map(Text::from)
                .to_vec(),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            ..Default::default()
        }
        .into(),
        users(),
        Restart::default().into(),
        users(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
