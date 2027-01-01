//! A DAG is ready only when every reachable unmerged block was read (#2600).
//!
//! Each test plants one local blockstore fault on a stored child: a read that
//! comes back empty although the block was linked and present (a delete inside
//! one walk), a read error, a storage conflict or a hash mismatch. No client or
//! testo action can make a local blockstore read fail, so these drive the walk,
//! the fetcher, the pushlog admission, the pending retry and the DocSync
//! re-merge directly, on the production code paths.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use defra_core::{
    Block, CollectionDeltaPayload, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload,
};
use kovan::AtomOption;
use rapidhash::{HashMapExt, RapidHashMap};

use super::*;
use crate::error::Error;
use crate::sync::manager::links::{find_all_missing_links, frontier_or_unknown};
use crate::sync::manager::SyncManager;

/// What a planted fault makes a `get` of its block return.
#[derive(Clone, Copy, Debug)]
enum Fault {
    /// The block is deleted as it is read, so it reads as absent: a delete
    /// that lands after the walk saw the block stored.
    Gone,
    /// A storage read error.
    Storage,
    /// A storage transaction conflict.
    Conflict,
}

/// A fault on one CID. Only gets that find the block stored count: the
/// `skip` first of them read normally, the next `times` fail.
#[derive(Clone, Copy)]
struct Plan {
    cid: Cid,
    fault: Fault,
    skip: usize,
    times: usize,
}

/// Pause once after a presence check takes its snapshot but before it returns.
struct PresencePause {
    claimed: AtomicBool,
    checked: regolith::sync::Notify,
    resume: regolith::sync::Notify,
}

/// `DefraBlockstore` with one fault that can be planted on a stored block,
/// and counters of every `get` and `has`.
struct FaultyBlockstore {
    inner: Arc<DefraBlockstore>,
    plan: AtomOption<Plan>,
    presence_pause: AtomOption<(Cid, Arc<PresencePause>)>,
    present_gets: AtomicUsize,
    gets: AtomicUsize,
    hases: AtomicUsize,
}

impl FaultyBlockstore {
    fn new() -> Arc<Self> {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        Arc::new(Self {
            inner: Arc::new(DefraBlockstore::new(store, true)),
            plan: AtomOption::none(),
            presence_pause: AtomOption::none(),
            present_gets: AtomicUsize::new(0),
            gets: AtomicUsize::new(0),
            hases: AtomicUsize::new(0),
        })
    }

    /// Fail every get of `cid` that finds it stored.
    fn fail(&self, cid: Cid, fault: Fault) {
        self.fail_some(cid, fault, 0, usize::MAX);
    }

    /// Read `cid` normally `skip` times, then fail the next `times` gets.
    fn fail_some(&self, cid: Cid, fault: Fault, skip: usize, times: usize) {
        self.present_gets.store(0, Ordering::SeqCst);
        self.plan.store_some(Plan {
            cid,
            fault,
            skip,
            times,
        });
    }

    fn heal(&self) {
        self.plan.store_none();
    }

    fn pause_presence(&self, cid: Cid) -> Arc<PresencePause> {
        let pause = Arc::new(PresencePause {
            claimed: AtomicBool::new(false),
            checked: regolith::sync::Notify::new(),
            resume: regolith::sync::Notify::new(),
        });
        self.presence_pause.store_some((cid, Arc::clone(&pause)));
        pause
    }

    fn reset_counts(&self) {
        self.gets.store(0, Ordering::SeqCst);
        self.hases.store(0, Ordering::SeqCst);
    }

    fn counts(&self) -> (usize, usize) {
        (
            self.gets.load(Ordering::SeqCst),
            self.hases.load(Ordering::SeqCst),
        )
    }
}

#[async_trait]
impl Blockstore for FaultyBlockstore {
    async fn get(&self, cid: &Cid) -> blockstore::Result<Option<Bytes>> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        let data = self.inner.get(cid).await?;
        let plan = self.plan.load().map(|plan| *plan);
        let Some(plan) = plan.filter(|plan| plan.cid == *cid && data.is_some()) else {
            return Ok(data);
        };
        let n = self.present_gets.fetch_add(1, Ordering::SeqCst);
        if n < plan.skip || n - plan.skip >= plan.times {
            return Ok(data);
        }
        match plan.fault {
            Fault::Gone => {
                self.inner.delete(cid).await?;
                Ok(None)
            }
            Fault::Storage => Err(blockstore::Error::Internal(
                "injected storage read fault".into(),
            )),
            Fault::Conflict => Err(blockstore::Error::Storage(
                storage::corekv::Error::TxnConflict,
            )),
        }
    }

    async fn put(&self, cid: &Cid, data: &[u8]) -> blockstore::Result<()> {
        self.inner.put(cid, data).await
    }

    async fn put_many(&self, blocks: &[(&Cid, &[u8])]) -> blockstore::Result<()> {
        self.inner.put_many(blocks).await
    }

    async fn has(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.hases.fetch_add(1, Ordering::SeqCst);
        let present = self.inner.has(cid).await?;
        let pause = self
            .presence_pause
            .load()
            .as_deref()
            .and_then(|(target, pause)| {
                (*target == *cid && !pause.claimed.swap(true, Ordering::Relaxed))
                    .then(|| Arc::clone(pause))
            });
        if let Some(pause) = pause {
            pause.checked.notify_one();
            pause.resume.notified().await;
        }
        Ok(present)
    }

    async fn delete(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.delete(cid).await
    }

    async fn get_size(&self, cid: &Cid) -> blockstore::Result<Option<usize>> {
        self.inner.get_size(cid).await
    }

    async fn all_cids(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.all_cids().await
    }

    fn hash_on_read(&self, enabled: bool) {
        self.inner.hash_on_read(enabled);
    }

    async fn is_merged(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.is_merged(cid).await
    }

    async fn mark_as_merged(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.mark_as_merged(cid).await
    }

    async fn get_unmerged(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.get_unmerged().await
    }
}

/// A root with one child `child` and, when `absent` is set, a second child
/// that is never stored. Root and `child` are stored unmerged.
async fn stored_dag(blockstore: &FaultyBlockstore, absent: bool) -> (Cid, Vec<u8>, Cid, Cid) {
    let (root, root_data, child, child_data) = single_child_dag();
    let gone_data = encode_ipld(ipld!({ "value": "never stored" }));
    let gone = make_cid(&gone_data);
    let (root, root_data) = if absent {
        let data = encode_ipld(ipld!({ "child": child, "gone": gone }));
        (make_cid(&data), data)
    } else {
        (root, root_data)
    };
    blockstore.put(&root, &root_data).await.unwrap();
    blockstore.put(&child, &child_data).await.unwrap();
    (root, root_data, child, gone)
}

// ----- The walk -----

#[test]
fn a_linked_child_that_reads_as_gone_is_missing() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (_, root_data, child, _) = stored_dag(&blockstore, false).await;
        blockstore.fail(child, Fault::Gone);

        let missing =
            find_all_missing_links(blockstore.as_ref(), &root_data, &SyncDiagnostics::default())
                .await;

        assert_eq!(
            missing.unwrap(),
            vec![child],
            "an unread child was taken as present"
        );
    })
    .unwrap();
}

#[test]
fn a_child_read_error_fails_the_walk() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (_, root_data, child, _) = stored_dag(&blockstore, false).await;
        blockstore.fail(child, Fault::Storage);

        let walk =
            find_all_missing_links(blockstore.as_ref(), &root_data, &SyncDiagnostics::default())
                .await;

        assert!(
            matches!(walk, Err(Error::BlockstoreError(ref msg)) if msg.contains("injected")),
            "a failed child read must fail the walk, got {walk:?}"
        );
    })
    .unwrap();
}

#[test]
fn a_child_read_conflict_stays_a_typed_retriable_conflict() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (_, root_data, child, _) = stored_dag(&blockstore, false).await;
        blockstore.fail(child, Fault::Conflict);

        let error =
            find_all_missing_links(blockstore.as_ref(), &root_data, &SyncDiagnostics::default())
                .await
                .unwrap_err();

        assert!(matches!(error, Error::BlockstoreTxnConflict), "{error:?}");
        assert!(error.is_retriable());
    })
    .unwrap();
}

#[test]
fn an_absent_child_is_missing_and_each_child_is_read_once() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (_, root_data, _, gone) = stored_dag(&blockstore, true).await;
        blockstore.reset_counts();

        let missing =
            find_all_missing_links(blockstore.as_ref(), &root_data, &SyncDiagnostics::default())
                .await
                .unwrap();

        assert_eq!(missing, vec![gone]);
        assert_eq!(
            blockstore.counts(),
            (2, 0),
            "one get per unmerged child, and no has"
        );
    })
    .unwrap();
}

#[test]
fn a_child_whose_bytes_mismatch_its_hash_fails_the_walk() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (root, root_data, child, _) = single_child_dag();
        blockstore.put(&root, &root_data).await.unwrap();
        blockstore
            .put(&child, &encode_ipld(ipld!({ "value": "corrupt" })))
            .await
            .unwrap();
        blockstore.hash_on_read(true);

        let walk =
            find_all_missing_links(blockstore.as_ref(), &root_data, &SyncDiagnostics::default())
                .await;

        assert!(
            matches!(walk, Err(Error::BlockstoreError(ref msg)) if msg.contains("hash mismatch")),
            "a corrupt child must not be dropped, got {walk:?}"
        );
    })
    .unwrap();
}

#[test]
fn an_unknown_frontier_is_the_root_and_is_counted() {
    let diagnostics = SyncDiagnostics::default();
    let root = make_cid(b"root");

    let frontier = frontier_or_unknown(root, Err(Error::BlockstoreTxnConflict), &diagnostics);

    assert_eq!(frontier, vec![root]);
    assert_eq!(diagnostics.snapshot().missing_link_walks.errors, 1);
    assert!(frontier_or_unknown(root, Ok(Vec::new()), &diagnostics).is_empty());
    assert_eq!(diagnostics.snapshot().missing_link_walks.errors, 1);
}

// ----- The fetcher -----

fn context() -> DagFetchContext {
    DagFetchContext::new(
        "doc-id".to_string(),
        "collection-id".to_string(),
        "creator-id".to_string(),
        PeerId::new("remote-peer".to_string()),
    )
}

fn transport(
    blockstore: &FaultyBlockstore,
    selective: RapidHashMap<Cid, Vec<u8>>,
) -> TestTransport {
    TestTransport::new(blockstore.inner.clone(), selective)
}

async fn attempt(
    transport: &TestTransport,
    blockstore: &Arc<FaultyBlockstore>,
    root: Cid,
    diagnostics: &SyncDiagnostics,
) -> FetchAttemptOutcome {
    let context = context();
    let mut providers = ProviderRotation::new(context.providers());
    let health = crate::sync::coordinator::provider_health::ProviderHealth::default();
    let mut state = ProviderFetchState::new(&mut providers, &health, diagnostics);
    let missing = local_missing_links(blockstore.as_ref(), &root, diagnostics, &context)
        .await
        .and_then(|(_, missing)| missing)
        .filter(|missing| !missing.is_empty());
    fetch_dag_attempt(
        &DynTransport::from_transport(transport.clone()),
        blockstore.as_ref(),
        root,
        &mut { context },
        &mut state,
        missing,
    )
    .await
}

/// Every walk inside the selective loop reads the child, and only the final
/// verification walk fails: the attempt must end incomplete.
#[test]
fn a_read_fault_at_final_verification_is_not_complete() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (root, root_data, child, child_data) = single_child_dag();
        blockstore.put(&root, &root_data).await.unwrap();
        let transport = transport(&blockstore, RapidHashMap::from_iter([(child, child_data)]));
        // The child is fetched in the loop, read by its next walk, then fails.
        blockstore.fail_some(child, Fault::Storage, 1, usize::MAX);
        let diagnostics = SyncDiagnostics::default();

        let outcome = attempt(&transport, &blockstore, root, &diagnostics).await;

        assert!(
            matches!(outcome, FetchAttemptOutcome::Incomplete(..)),
            "final verification fault reported {outcome:?}"
        );
        assert_eq!(transport.sync_batches(), vec![vec![child]]);
        assert_eq!(diagnostics.snapshot().missing_link_walks.errors, 1);
    })
    .unwrap();
}

/// A rooted reply delivers the missing child and the walk right after it
/// fails: the attempt goes on to the selective walk and ends incomplete.
#[test]
fn a_read_fault_after_a_rooted_reply_is_not_complete() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (root, root_data, child, child_data) = single_child_dag();
        blockstore.put(&root, &root_data).await.unwrap();
        let transport = transport(&blockstore, RapidHashMap::from_iter([(child, child_data)]));
        // The child reads as absent until the rooted reply stores it, then
        // every read of it fails.
        blockstore.fail(child, Fault::Storage);
        let diagnostics = SyncDiagnostics::default();
        let context = context().with_rooted_provider_discovery();
        let mut providers = ProviderRotation::new(context.providers());
        let health = crate::sync::coordinator::provider_health::ProviderHealth::default();
        let mut state = ProviderFetchState::new(&mut providers, &health, &diagnostics);

        let missing = local_missing_links(blockstore.as_ref(), &root, &diagnostics, &context)
            .await
            .and_then(|(_, missing)| missing)
            .filter(|missing| !missing.is_empty());
        let outcome = fetch_dag_attempt(
            &DynTransport::from_transport(transport.clone()),
            blockstore.as_ref(),
            root,
            &mut { context },
            &mut state,
            missing,
        )
        .await;

        assert_eq!(
            transport.sync_batches().first(),
            Some(&vec![child]),
            "the rooted request asks the publisher for the missing child"
        );
        assert!(
            matches!(outcome, FetchAttemptOutcome::Incomplete(..)),
            "a fault after the rooted reply reported {outcome:?}"
        );
        assert!(diagnostics.snapshot().missing_link_walks.errors >= 1);
    })
    .unwrap();
}

/// With the root held, a child that fails to read fails the opening walk
/// and the selective walk: the attempt ends incomplete and both failed walks
/// are counted.
#[test]
fn a_read_fault_counts_each_failed_walk() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (root, _, child, _) = stored_dag(&blockstore, false).await;
        let transport = transport(&blockstore, RapidHashMap::new());
        blockstore.fail(child, Fault::Storage);
        let diagnostics = SyncDiagnostics::default();

        let outcome = attempt(&transport, &blockstore, root, &diagnostics).await;

        assert!(
            matches!(outcome, FetchAttemptOutcome::Incomplete(..)),
            "a read fault reported {outcome:?}"
        );
        assert_eq!(
            diagnostics.snapshot().missing_link_walks.errors,
            2,
            "the opening walk and the selective walk both failed"
        );
    })
    .unwrap();
}

/// A child read as gone between two walks is asked for again.
#[test]
fn a_child_gone_between_walks_is_fetched_again() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (root, _, child, _) = stored_dag(&blockstore, false).await;
        let child_data = blockstore
            .inner
            .get(&child)
            .await
            .unwrap()
            .unwrap()
            .to_vec();
        let transport = transport(&blockstore, RapidHashMap::from_iter([(child, child_data)]));
        // Read at the attempt's first walk, deleted as the next one reads it.
        blockstore.fail_some(child, Fault::Gone, 1, 1);
        let diagnostics = SyncDiagnostics::default();

        let outcome = attempt(&transport, &blockstore, root, &diagnostics).await;

        assert!(
            matches!(outcome, FetchAttemptOutcome::Complete(_)),
            "{outcome:?}"
        );
        assert!(
            transport.sync_batches().contains(&vec![child]),
            "a child gone between walks must be fetched again: {:?}",
            transport.sync_batches()
        );
    })
    .unwrap();
}

async fn fetch_events(
    transport: TestTransport,
    blockstore: Arc<FaultyBlockstore>,
    root: Cid,
    context: DagFetchContext,
    limiter: DagFetchLimiter,
    diagnostics: Arc<SyncDiagnostics>,
) -> ((FetchTaskEnd, AttemptSample), Vec<SyncEvent>) {
    let (tx, mut rx) = mpsc::channel(8);
    let end = poll_fetch_dag(
        transport,
        blockstore,
        tx,
        root,
        context,
        limiter,
        diagnostics,
    )
    .await;
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    (end, events)
}

/// With no provider connected, a local DAG whose child fails to read is not
/// ready: the fetch defers and leaves the root to its clock.
#[test]
fn no_provider_and_a_read_fault_is_not_ready() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (root, _, child, _) = stored_dag(&blockstore, false).await;
        let transport = transport(&blockstore, RapidHashMap::new());
        transport.set_connected_peers(Vec::new());
        blockstore.fail(child, Fault::Storage);

        let (end, events) = fetch_events(
            transport,
            blockstore,
            root,
            context(),
            DagFetchLimiter::new(1),
            diagnostics(),
        )
        .await;

        assert_eq!(end, (FetchTaskEnd::Settled, AttemptSample::Skipped));
        assert!(
            events.is_empty(),
            "no DagReady for an unread DAG: {events:?}"
        );
    })
    .unwrap();
}

/// A superseded clock fetch over a DAG whose child fails to read ends
/// without DagReady.
#[test]
fn a_cancelled_fetch_with_a_read_fault_is_not_ready() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (root, _, child, _) = stored_dag(&blockstore, false).await;
        let transport = transport(&blockstore, RapidHashMap::new());
        blockstore.fail(child, Fault::Storage);
        let (manager, _events) = SyncManager::new(
            blockstore.clone(),
            Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
            crate::sync::manager::SyncConfig::default(),
        );
        let context = context().with_pending_lease(manager.pending_dag_lease(root));
        assert!(!context.is_current());

        let (end, events) = fetch_events(
            transport,
            blockstore,
            root,
            context,
            DagFetchLimiter::new(1),
            diagnostics(),
        )
        .await;

        assert_eq!(end.0, FetchTaskEnd::Settled);
        assert!(
            events.is_empty(),
            "no DagReady for an unread DAG: {events:?}"
        );
    })
    .unwrap();
}

/// A storage conflict on every walk leaves the fetch incomplete, retried in
/// place, and its limiter permit free afterwards.
#[test]
fn a_conflicting_read_is_incomplete_and_releases_its_permit() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (root, _, child, _) = stored_dag(&blockstore, false).await;
        let transport = transport(&blockstore, RapidHashMap::new());
        blockstore.fail(child, Fault::Conflict);
        let limiter = DagFetchLimiter::new(1);
        let diagnostics = diagnostics();

        let (end, events) = fetch_events(
            transport,
            blockstore,
            root,
            context(),
            limiter.clone(),
            Arc::clone(&diagnostics),
        )
        .await;

        assert!(
            matches!(end.1, AttemptSample::Incomplete { .. }),
            "conflict ended {end:?}"
        );
        assert!(
            events.is_empty(),
            "no DagReady for an unread DAG: {events:?}"
        );
        assert_eq!(
            diagnostics.snapshot().missing_link_walks.errors,
            2 * u64::from(MAX_FETCH_ATTEMPTS),
            "each attempt's opening and selective walks fail and are counted"
        );
        let peer = PeerId::new("remote-peer".to_string());
        assert!(
            futures::FutureExt::now_or_never(limiter.acquire(&peer, None))
                .flatten()
                .is_some(),
            "the fetch's permit was not released"
        );
    })
    .unwrap();
}

// ----- PushLog admission and the pending retry -----

fn lww(field: &str) -> (Cid, Vec<u8>) {
    let block = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: field.to_string(),
            priority: 1,
            collection_version_id: "schema1".to_string(),
            data: b"value".to_vec(),
        }),
        vec![],
        vec![],
    );
    (block.generate_cid().unwrap(), block.to_dag_cbor().unwrap())
}

fn history_link(priority: u64, parents: Vec<Cid>) -> (Cid, Vec<u8>) {
    let block = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: "history".to_string(),
            priority,
            collection_version_id: "schema1".to_string(),
            data: vec![priority as u8],
        }),
        parents,
        vec![],
    );
    (block.generate_cid().unwrap(), block.to_dag_cbor().unwrap())
}

fn composite(priority: u64, links: &[(&str, Cid)]) -> (Cid, Vec<u8>) {
    let block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "schema1".to_string(),
            priority,
            status: 1,
        }),
        vec![],
        links
            .iter()
            .map(|(name, cid)| DAGLink::new(*name, *cid))
            .collect(),
    );
    (block.generate_cid().unwrap(), block.to_dag_cbor().unwrap())
}

fn collection(links: &[(&str, Cid)]) -> (Cid, Vec<u8>) {
    let block = Block::new(
        CrdtDelta::Collection(CollectionDeltaPayload {
            collection_version_id: "schema1".to_string(),
            priority: 1,
        }),
        vec![],
        links
            .iter()
            .map(|(name, cid)| DAGLink::new(*name, *cid))
            .collect(),
    );
    (block.generate_cid().unwrap(), block.to_dag_cbor().unwrap())
}

fn manager(
    blockstore: &Arc<FaultyBlockstore>,
) -> (SyncManager, crate::sync::manager::SyncEventReceiver) {
    SyncManager::new(
        blockstore.clone(),
        Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
        crate::sync::manager::SyncConfig::default(),
    )
}

async fn push(manager: &SyncManager, doc: &str, root: Cid, bytes: &[u8]) {
    manager
        .process_pushlog(
            &PushLogBroadcast::new(
                doc.to_string(),
                Bytes::from(root.to_bytes()),
                "collection1".to_string(),
                "creator1".to_string(),
                Bytes::copy_from_slice(bytes),
            ),
            Some("peer-1"),
            true,
            None,
        )
        .await
        .expect("the push is acked");
}

fn dag_ready(events: &mut crate::sync::manager::SyncEventReceiver) -> Vec<Cid> {
    let mut ready = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let SyncEvent::DagReady { root_cid, .. } = event {
            ready.push(root_cid);
        }
    }
    ready
}

/// A push whose stored child fails to read is acked and registered with an
/// unknown frontier; once the read heals, the retry completes it once.
#[test]
fn a_push_over_an_unreadable_child_is_acked_and_owned() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, mut events) = manager(&blockstore);
        let (field, field_bytes) = lww("name");
        let (root, root_bytes) = composite(1, &[("name", field)]);
        blockstore.put(&field, &field_bytes).await.unwrap();
        blockstore.fail(field, Fault::Storage);

        push(&manager, "doc1", root, &root_bytes).await;

        assert_eq!(manager.pending_dag_missing(&root), vec![root]);
        assert!(manager.diagnostics().snapshot().missing_link_walks.errors >= 1);
        assert!(dag_ready(&mut events).is_empty());

        blockstore.heal();
        assert!(manager.retry_pending_dag(&root).await.unwrap());
        assert_eq!(dag_ready(&mut events), vec![root]);
    })
    .unwrap();
}

/// A pending retry whose child reads as gone, or fails to read, is not
/// ready: the root stays owned, with the child or an unknown frontier.
#[test]
fn a_pending_retry_over_an_unread_child_is_not_ready() {
    for fault in [Fault::Gone, Fault::Storage] {
        workers::block_on(async {
            let blockstore = FaultyBlockstore::new();
            let (manager, mut events) = manager(&blockstore);
            let (field, field_bytes) = lww("name");
            let (root, root_bytes) = composite(1, &[("name", field)]);
            push(&manager, "doc1", root, &root_bytes).await;
            assert_eq!(manager.pending_dag_missing(&root), vec![field]);
            blockstore.put(&field, &field_bytes).await.unwrap();
            blockstore.fail(field, fault);

            let ready = manager.retry_pending_dag(&root).await;

            assert!(!ready.unwrap(), "{fault:?}: an unread child read as ready");
            assert!(dag_ready(&mut events).is_empty(), "{fault:?}");
            let (frontier, errors) = match fault {
                Fault::Gone => (vec![field], 0),
                _ => (vec![root], 1),
            };
            assert_eq!(manager.pending_dag_missing(&root), frontier, "{fault:?}");
            assert_eq!(
                manager.diagnostics().snapshot().missing_link_walks.errors,
                errors,
                "{fault:?}"
            );
        })
        .unwrap();
    }
}

/// Two roots wait on one block; when it lands, one root's walk fails. The
/// other still completes, and the arrival is not an error.
#[test]
fn one_failing_root_does_not_stop_the_waiter_sweep() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, mut events) = manager(&blockstore);
        let (shared, shared_bytes) = lww("shared");
        let (faulty, faulty_bytes) = lww("faulty");
        blockstore.put(&faulty, &faulty_bytes).await.unwrap();
        let (failing, failing_bytes) = composite(1, &[("shared", shared), ("faulty", faulty)]);
        let (healthy, healthy_bytes) = composite(2, &[("shared", shared)]);
        push(&manager, "doc1", failing, &failing_bytes).await;
        push(&manager, "doc2", healthy, &healthy_bytes).await;
        assert_eq!(manager.pending_dag_missing(&failing), vec![shared]);
        assert_eq!(manager.pending_dag_missing(&healthy), vec![shared]);
        blockstore.put(&shared, &shared_bytes).await.unwrap();
        blockstore.fail(faulty, Fault::Storage);

        let completed = manager.retry_pending_dags_waiting_on(&shared).await;

        assert_eq!(completed.unwrap(), vec![healthy]);
        assert_eq!(dag_ready(&mut events), vec![healthy]);
        assert_eq!(manager.pending_dag_missing(&failing), vec![failing]);
    })
    .unwrap();
}

/// A pushed head completes the frontier of a root waiting on it, whose own
/// walk then fails: the head, already registered, is still acked.
#[test]
fn a_registered_head_is_acked_when_a_root_it_advances_fails_to_read() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, mut events) = manager(&blockstore);
        let (field, field_bytes) = lww("name");
        let (faulty, faulty_bytes) = lww("faulty");
        blockstore.put(&field, &field_bytes).await.unwrap();
        blockstore.put(&faulty, &faulty_bytes).await.unwrap();
        let (head, head_bytes) = composite(1, &[("name", field)]);
        let (root, root_bytes) = collection(&[("doc1", head), ("faulty", faulty)]);
        push(&manager, "doc1", root, &root_bytes).await;
        assert_eq!(manager.pending_dag_missing(&root), vec![head]);
        blockstore.fail(faulty, Fault::Storage);

        push(&manager, "doc1", head, &head_bytes).await;

        assert!(manager.pending_dag_snapshot(&head).is_some());
        assert_eq!(manager.pending_dag_missing(&root), vec![root]);
        assert!(!dag_ready(&mut events).contains(&root));
    })
    .unwrap();
}

/// After a restart, the restore sweep walks a persisted root whose stored
/// child fails to read: the root keeps the frontier `[root]` and the failed
/// walk is counted.
#[test]
fn a_restore_walk_over_an_unreadable_child_is_counted() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let pending = Arc::new(crate::sync::pending_store::PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        let (field, field_bytes) = lww("name");
        let (root, root_bytes) = composite(1, &[("name", field)]);
        {
            let (before, _events) = manager(&blockstore);
            before.install_pending_dag_store(pending.clone()).await;
            push(&before, "doc1", root, &root_bytes).await;
            assert_eq!(before.pending_dag_missing(&root), vec![field]);
        }
        blockstore.put(&field, &field_bytes).await.unwrap();
        blockstore.fail(field, Fault::Storage);
        let (after, mut events) = manager(&blockstore);
        after.install_pending_dag_store(pending).await;

        after.resync_persisted_pending_dags().await;

        assert_eq!(after.pending_dag_missing(&root), vec![root]);
        assert!(
            after.pending_dag_snapshot(&root).unwrap().omitted_links,
            "a failed restore walk leaves the frontier unknown"
        );
        assert!(dag_ready(&mut events).is_empty());
        assert_eq!(
            after.diagnostics().snapshot().missing_link_walks.errors,
            1,
            "the failed restore walk is counted"
        );
    })
    .unwrap();
}

// ----- DocSync re-merge -----

/// A DocSync reply names a local unmerged head whose child fails to read:
/// it is not re-merged as complete, it goes to the fetch list. The fault
/// fails only the re-merge's read, so the DocSync fetcher reads the DAG
/// whole and marks the head ready: dropping the head instead of fetching it
/// would leave it never ready.
#[test]
fn doc_sync_remerge_over_an_unreadable_child_fetches_instead() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (field, field_bytes) = lww("name");
        let (root, root_bytes) = composite(1, &[("name", field)]);
        blockstore.put(&field, &field_bytes).await.unwrap();
        blockstore.put(&root, &root_bytes).await.unwrap();
        blockstore.fail_some(field, Fault::Storage, 0, 1);
        let (coordinator, mut events) = crate::sync::coordinator::SyncCoordinator::new(
            crate::sync::coordinator::access_tests::NoopTransport::new(),
            blockstore.clone(),
            crate::network::test_network(),
            crate::sync::manager::SyncConfig::default(),
        )
        .await
        .unwrap();

        coordinator
            .handle_doc_sync_reply(
                PeerId::new("remote-peer".to_string()),
                DocSyncReply {
                    results: vec![crate::message::DocSyncItem {
                        doc_id: "doc1".to_string(),
                        heads: vec![root.to_bytes()],
                    }],
                    ..DocSyncReply::default()
                },
            )
            .await
            .unwrap();

        crate::rt::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match events.try_recv() {
                    Ok(SyncEvent::BlockReceived { cid, .. }) if cid == root => {
                        panic!("an unread DAG was re-merged as complete")
                    }
                    Ok(SyncEvent::DagReady { root_cid, .. }) if root_cid == root => break,
                    Ok(_) => {}
                    Err(_) => crate::rt::yield_now().await,
                }
            }
        })
        .await
        .expect("the DocSync fetcher makes the unread head ready");
        assert_eq!(
            coordinator
                .manager()
                .diagnostics()
                .snapshot()
                .missing_link_walks
                .errors,
            1
        );
    })
    .unwrap();
}

// ----- A fault reading the root block itself -----

/// A push whose stored child does not match its hash registers with the
/// frontier `[root]`, so the push's own closing sweep retries the root. When
/// that read of the root fails too, the head stays registered, keeps the
/// frontier `[root]`, and the push is acked, not answered with an error.
#[test]
fn a_root_read_fault_in_the_push_sweep_still_acks_the_registered_head() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, mut events) = manager(&blockstore);
        let (field, _) = lww("name");
        let (_, other_bytes) = lww("other");
        let (root, root_bytes) = composite(1, &[("name", field)]);
        blockstore.put(&field, &other_bytes).await.unwrap();
        blockstore.hash_on_read(true);
        blockstore.fail(root, Fault::Storage);

        push(&manager, "doc1", root, &root_bytes).await;

        assert!(manager.pending_dag_snapshot(&root).is_some());
        assert_eq!(manager.pending_dag_missing(&root), vec![root]);
        assert!(dag_ready(&mut events).is_empty());
    })
    .unwrap();
}

/// A refill whose root read fails publishes the unknown frontier, and the root
/// stays eligible: the omitted leaf is still admitted at capacity.
#[test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
fn failed_refill_still_admits_the_off_window_leaf() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, _events) = SyncManager::new(
            blockstore.clone(),
            Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
            crate::sync::manager::SyncConfig {
                max_pending_dags: 1,
                max_pending_frontier_per_root: 1,
                ..crate::sync::manager::SyncConfig::default()
            },
        );
        let (leaf_a, leaf_a_bytes) = lww("a");
        let (leaf_b, leaf_b_bytes) = lww("b");
        let (root, root_bytes) = composite(1, &[("a", leaf_a), ("b", leaf_b)]);
        blockstore.put(&leaf_a, &leaf_a_bytes).await.unwrap();
        push(&manager, "doc1", root, &root_bytes).await;
        let initial = manager.pending_dag_snapshot(&root).unwrap();
        assert!(!initial.omitted_links);
        assert_eq!(manager.pending_dag_missing(&root), vec![leaf_b]);

        blockstore.fail(root, Fault::Storage);
        assert!(!manager.retry_pending_dag(&root).await.unwrap());
        blockstore.heal();
        let after = manager.pending_dag_snapshot(&root).unwrap();
        assert!(after.omitted_links);
        assert_eq!(manager.pending_dag_missing(&root), vec![root]);
        assert!(!after.missing.contains(&leaf_b));

        push(&manager, "doc1", leaf_b, &leaf_b_bytes).await;
        assert!(blockstore.has(&leaf_b).await.expect("stored"));
    })
    .unwrap();
}

/// Three roots wait on one block; when it lands, one root's own block is
/// gone, fails to read or conflicts. Every other root still completes, the
/// arrival is not an error, and the failing root keeps the frontier `[root]`.
#[test]
fn a_root_read_fault_does_not_stop_the_waiter_sweep() {
    for fault in [Fault::Gone, Fault::Storage, Fault::Conflict] {
        for which in 0..3 {
            workers::block_on(async {
                let blockstore = FaultyBlockstore::new();
                let (manager, mut events) = manager(&blockstore);
                let (shared, shared_bytes) = lww("shared");
                let mut roots = Vec::new();
                for priority in 1..=3 {
                    let (root, root_bytes) = composite(priority, &[("shared", shared)]);
                    push(&manager, &format!("doc{priority}"), root, &root_bytes).await;
                    assert_eq!(manager.pending_dag_missing(&root), vec![shared]);
                    roots.push(root);
                }
                blockstore.put(&shared, &shared_bytes).await.unwrap();
                blockstore.fail(roots[which], fault);

                let completed = manager.retry_pending_dags_waiting_on(&shared).await;

                let case = format!("{fault:?} which={which}");
                let mut healthy: Vec<Cid> = roots
                    .iter()
                    .enumerate()
                    .filter(|(idx, _)| *idx != which)
                    .map(|(_, root)| *root)
                    .collect();
                healthy.sort();
                let mut completed = completed.expect("the arrival is not an error");
                completed.sort();
                assert_eq!(completed, healthy, "{case}");
                let mut ready = dag_ready(&mut events);
                ready.sort();
                assert_eq!(ready, healthy, "{case}");
                assert_eq!(
                    manager.pending_dag_missing(&roots[which]),
                    vec![roots[which]],
                    "{case}"
                );
                let walk_errors = manager.diagnostics().snapshot().missing_link_walks.errors;
                match fault {
                    Fault::Gone => assert_eq!(walk_errors, 0, "{case}"),
                    _ => assert!(walk_errors >= 1, "{case}"),
                }
            })
            .unwrap();
        }
    }
}

// ----- The CAR size-limit check -----

/// A CAR response with a size-limit notice arrives while a stored child of
/// the root fails to read. The fault is local, so the response is not
/// reported as the provider's failure: it completes, and the walk error is
/// counted for the readiness check that follows.
#[test]
fn a_local_read_fault_in_the_car_size_check_is_not_the_providers_failure() {
    use crate::sync::coordinator::event_handler::car::CarIngestDisposition;
    for fault in [Fault::Storage, Fault::Conflict] {
        workers::block_on(async {
            let blockstore = FaultyBlockstore::new();
            let (field, field_bytes) = lww("name");
            let (root, root_bytes) = composite(1, &[("name", field)]);
            blockstore.put(&field, &field_bytes).await.unwrap();
            blockstore.fail(field, fault);
            let (coordinator, _events) = crate::sync::coordinator::SyncCoordinator::new(
                crate::sync::coordinator::access_tests::NoopTransport::new(),
                blockstore.clone(),
                crate::network::test_network(),
                crate::sync::manager::SyncConfig::default(),
            )
            .await
            .unwrap();
            let (unrelated, _) = lww("unrelated");
            let car = crate::sync::car::encode_car_response(
                &[root],
                &[(&root, &root_bytes)],
                &[(unrelated, crate::sync::car::CAR_MAX_REPLY_BYTES + 1)],
            )
            .unwrap();

            let disposition = coordinator
                .handle_car_fetch_response(PeerId::new("provider".to_string()), root, car)
                .await;

            assert_eq!(
                disposition.expect("a local fault is not the provider's error"),
                CarIngestDisposition::Completed,
                "{fault:?}"
            );
            assert!(
                coordinator
                    .manager()
                    .diagnostics()
                    .snapshot()
                    .missing_link_walks
                    .errors
                    >= 1,
                "{fault:?}"
            );
        })
        .unwrap();
    }
}

// ----- Frontier omission -----

/// A fresh push whose walk failed keeps the root eligible, so a nested
/// dependency the walk could not name is still admitted at capacity.
#[test]
fn failed_push_walk_still_admits_nested_dependency() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, _events) = SyncManager::new(
            blockstore.clone(),
            Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
            crate::sync::manager::SyncConfig {
                max_pending_dags: 1,
                max_pending_frontier_per_root: 1,
                ..crate::sync::manager::SyncConfig::default()
            },
        );
        let (field, field_bytes) = lww("name");
        let (nested, nested_bytes) = lww("nested");
        // The sibling links to `nested`, which is absent: only a walk that
        // reads the sibling can name it.
        let (sibling, sibling_bytes) = composite(1, &[("nested", nested)]);
        let root = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema1".to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![
                DAGLink::new("name", field),
                DAGLink::new("sibling", sibling),
            ],
        );
        let root_bytes = root.to_dag_cbor().unwrap();
        let root_cid = root.generate_cid().unwrap();
        blockstore.put(&root_cid, &root_bytes).await.unwrap();
        // `field` is genuinely absent, so the window never empties and the
        // post-registration self-advance does not refill it.
        blockstore.put(&sibling, &sibling_bytes).await.unwrap();
        let _ = &field_bytes;

        // The walk sees the leaf but fails on the stored sibling.
        blockstore.fail(sibling, Fault::Storage);
        push(&manager, "doc1", root_cid, &root_bytes).await;
        assert!(
            manager
                .pending_dag_snapshot(&root_cid)
                .unwrap()
                .omitted_links,
            "a failed walk leaves the frontier unknown"
        );
        blockstore.heal();

        // A leaf nested under the sibling is a dependency of this DAG.
        let result = manager
            .process_pushlog(
                &PushLogBroadcast::new(
                    "doc1".to_string(),
                    Bytes::from(nested.to_bytes()),
                    "collection1".to_string(),
                    "creator1".to_string(),
                    Bytes::copy_from_slice(&nested_bytes),
                ),
                Some("peer-1"),
                true,
                None,
            )
            .await;
        assert!(
            result.is_ok(),
            "a failed walk does not prove the block is unrelated: {result:?}"
        );
        assert!(blockstore.has(&nested).await.expect("stored"));
    })
    .unwrap();
}

/// A different collection needs no storage reads. A shared field in this
/// collection can sit behind either an omitted or a newly arrived parent.
#[test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
fn capacity_probe_skips_unrelated_documents() {
    workers::block_on(async {
        for limit in [1, 2] {
            let blockstore = FaultyBlockstore::new();
            let (manager, _events) = SyncManager::new(
                blockstore.clone(),
                Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
                crate::sync::manager::SyncConfig {
                    max_pending_dags: 1,
                    max_pending_frontier_per_root: limit,
                    ..Default::default()
                },
            );
            let leaves = [lww("a"), lww("b")];
            let (root, bytes) = composite(1, &[("a", leaves[0].0), ("b", leaves[1].0)]);
            push(&manager, "doc1", root, &bytes).await;
            let dag = manager.pending_dag_snapshot(&root).unwrap();
            assert_eq!(dag.omitted_links, limit == 1);

            let (unrelated, data) = lww("unrelated");
            for (collection, doc) in [
                ("other", "doc1"),
                ("other", "doc2"),
                ("collection1", "doc2"),
            ] {
                let offer = PushLogBroadcast::new(
                    doc.to_string(),
                    Bytes::from(unrelated.to_bytes()),
                    collection.to_string(),
                    "creator1".to_string(),
                    Bytes::copy_from_slice(&data),
                );
                blockstore.reset_counts();
                let result = manager.process_pushlog(&offer, None, true, None).await;
                assert!(matches!(result, Err(Error::PendingDagCapacity { max: 1 })));
                if collection == "other" {
                    assert_eq!(blockstore.counts(), (0, 0), "no root get or window has");
                } else if dag.omitted_links {
                    assert_eq!(blockstore.counts(), (3, 0), "one root and its two leaves");
                } else {
                    assert_eq!(blockstore.counts(), (0, 2), "check the complete window");
                }
            }

            if dag.omitted_links {
                let (cid, data) = leaves
                    .iter()
                    .find(|(cid, _)| !dag.missing.contains(cid))
                    .unwrap();
                push(&manager, "doc2", *cid, data).await;
                assert!(blockstore.has(cid).await.unwrap());
            }

            // The same CID can occur in more than one document. An exact
            // waiter still admits it regardless of the offer's document.
            let (cid, data) = leaves
                .iter()
                .find(|(cid, _)| dag.missing.contains(cid))
                .unwrap();
            push(&manager, "doc2", *cid, data).await;
            assert!(blockstore.has(cid).await.unwrap());
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
fn capacity_probe_defers_when_a_stored_parent_is_unreadable() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, _events) = SyncManager::new(
            blockstore.clone(),
            Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
            crate::sync::manager::SyncConfig {
                max_pending_dags: 1,
                ..Default::default()
            },
        );
        let (leaf, data) = lww("field");
        let (parent, parent_data) = composite(1, &[("field", leaf)]);
        let (root, bytes) = composite(2, &[("parent", parent)]);
        push(&manager, "doc1", root, &bytes).await;
        blockstore.put(&parent, &parent_data).await.unwrap();
        blockstore.fail(parent, Fault::Storage);
        let offer = PushLogBroadcast::new(
            "doc2".into(),
            Bytes::from(leaf.to_bytes()),
            "collection1".into(),
            "creator1".into(),
            Bytes::from(data),
        );
        let result = manager.process_pushlog(&offer, None, true, None).await;
        assert!(matches!(result, Err(Error::PendingDagLookupInconclusive)));
        assert!(!blockstore.has(&leaf).await.unwrap());
        let snapshot = manager.diagnostics().snapshot();
        assert_eq!(snapshot.pending_dag_lookup_inconclusive, 1);
        assert_eq!(snapshot.pending_dag_capacity_shed, 0);

        blockstore.heal();
        manager
            .process_pushlog(&offer, None, true, None)
            .await
            .unwrap();
        assert!(blockstore.has(&leaf).await.unwrap());
    })
    .unwrap();
}

#[test]
fn a_metadata_only_update_reuses_the_suspended_probe() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, _events) = SyncManager::new(
            blockstore.clone(),
            Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
            crate::sync::manager::SyncConfig {
                max_pending_dags: 1,
                ..Default::default()
            },
        );
        let (parent, _) = lww("parent");
        let (root, bytes) = composite(1, &[("field", parent)]);
        push(&manager, "doc1", root, &bytes).await;
        let (child, bytes) = lww("unrelated");
        let offer = PushLogBroadcast::new(
            "doc2".into(),
            Bytes::from(child.to_bytes()),
            "collection1".into(),
            "creator1".into(),
            Bytes::from(bytes),
        );
        blockstore.reset_counts();
        let pause = blockstore.pause_presence(parent);
        let change = async {
            pause.checked.notified().await;
            assert!(manager
                .record_pending_dag_fetch_failure(&root, "busy")
                .is_some());
            pause.resume.notify_one();
        };
        let (result, ()) = crate::rt::time::timeout(std::time::Duration::from_secs(5), async {
            futures::join!(manager.process_pushlog(&offer, None, true, None), change)
        })
        .await
        .expect("metadata update and probe finish");
        assert!(matches!(result, Err(Error::PendingDagCapacity { max: 1 })));
        assert_eq!(blockstore.counts(), (0, 1), "only one window read");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
fn an_omission_alone_invalidates_the_suspended_probe() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, _events) = SyncManager::new(
            blockstore.clone(),
            Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
            crate::sync::manager::SyncConfig {
                max_pending_dags: 1,
                max_pending_frontier_per_root: 1,
                ..Default::default()
            },
        );
        // A refill retains the smallest CID. Losing the other leaf leaves
        // that exact window in place, but makes it incomplete.
        let mut leaves = [lww("a"), lww("b")];
        let (root, bytes) = composite(1, &[("a", leaves[0].0), ("b", leaves[1].0)]);
        leaves.sort_by_key(|(cid, _)| *cid);
        let [(indexed, _), (child, data)] = leaves;
        blockstore.put(&child, &data).await.unwrap();
        push(&manager, "doc1", root, &bytes).await;
        let before = manager.pending_dag_snapshot(&root).unwrap();
        assert!(!before.omitted_links);
        assert_eq!(manager.pending_dag_missing(&root), [indexed]);
        blockstore.delete(&child).await.unwrap();

        let pause = blockstore.pause_presence(indexed);
        let offer = PushLogBroadcast::new(
            "doc2".into(),
            Bytes::from(child.to_bytes()),
            "collection1".into(),
            "creator1".into(),
            Bytes::from(data),
        );
        let refill = async {
            pause.checked.notified().await;
            assert!(!manager.retry_pending_dag(&root).await.unwrap());
            let after = manager.pending_dag_snapshot(&root).unwrap();
            assert_eq!(before.missing, after.missing);
            assert!(after.omitted_links);
            pause.resume.notify_one();
        };
        let (result, ()) = crate::rt::time::timeout(std::time::Duration::from_secs(5), async {
            futures::join!(manager.process_pushlog(&offer, None, true, None), refill)
        })
        .await
        .expect("refill and suspended probe finish");
        result.expect("the second pass must rediscover the omitted leaf");
        assert!(blockstore.has(&child).await.unwrap());
    })
    .unwrap();
}

#[test]
fn a_suspended_window_read_defers_the_offer() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, _events) = SyncManager::new(
            blockstore.clone(),
            Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
            crate::sync::manager::SyncConfig {
                max_pending_dags: 1,
                ..Default::default()
            },
        );
        let (parent, _) = lww("parent");
        let (root, bytes) = composite(1, &[("field", parent)]);
        push(&manager, "doc1", root, &bytes).await;
        let pause = blockstore.pause_presence(parent);
        let (child, bytes) = lww("child");
        let offer = PushLogBroadcast::new(
            "doc2".into(),
            Bytes::from(child.to_bytes()),
            "collection1".into(),
            "creator1".into(),
            Bytes::from(bytes),
        );
        let result = crate::rt::time::timeout(
            std::time::Duration::from_secs(5),
            manager.process_pushlog(&offer, None, true, None),
        )
        .await
        .expect("bounded lookup");
        assert!(pause.claimed.load(Ordering::Relaxed));
        assert!(matches!(result, Err(Error::PendingDagLookupInconclusive)));
        let snapshot = manager.diagnostics().snapshot();
        assert_eq!(snapshot.pending_dag_lookup_inconclusive, 1);
        assert_eq!(snapshot.pending_dag_capacity_shed, 0);
        assert!(!blockstore.has(&child).await.unwrap());
        assert!(manager.pending_dag_missing(&root).contains(&parent));
    })
    .unwrap();
}

/// A collection head can need an unindexed field of a linked document, and
/// a collection-wide delivery can supply a field of a pending document.
#[test]
fn capacity_probe_includes_collection_dependencies() {
    workers::block_on(async {
        for (pending_doc, offered_doc) in [("", "doc1"), ("doc1", "")] {
            let blockstore = FaultyBlockstore::new();
            let (manager, _events) = SyncManager::new(
                blockstore.clone(),
                Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
                crate::sync::manager::SyncConfig {
                    max_pending_dags: 1,
                    max_pending_frontier_per_root: 1,
                    ..Default::default()
                },
            );
            let leaves = [lww("a"), lww("b")];
            let (doc, bytes) = composite(1, &[("a", leaves[0].0), ("b", leaves[1].0)]);
            let (root, bytes) = if pending_doc.is_empty() {
                blockstore.put(&doc, &bytes).await.unwrap();
                collection(&[("doc1", doc)])
            } else {
                (doc, bytes)
            };
            push(&manager, pending_doc, root, &bytes).await;
            let dag = manager.pending_dag_snapshot(&root).unwrap();
            assert!(dag.omitted_links);
            let (cid, data) = leaves
                .iter()
                .find(|(cid, _)| !dag.missing.contains(cid))
                .unwrap();
            push(&manager, offered_doc, *cid, data).await;
            assert!(blockstore.has(cid).await.unwrap());
        }
    })
    .unwrap();
}

/// A read fault in one root does not mask a dependency another root names.
#[test]
fn unreadable_root_does_not_mask_another_roots_dependency() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, _events) = SyncManager::new(
            blockstore.clone(),
            Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
            crate::sync::manager::SyncConfig {
                max_pending_dags: 2,
                max_pending_frontier_per_root: 1,
                ..crate::sync::manager::SyncConfig::default()
            },
        );
        let (resident, resident_bytes) = lww("resident");
        let (healthy_leaf, healthy_bytes) = lww("healthy");
        // The healthy root's window keeps the resident leaf; `healthy_leaf` is
        // off-window, so only its walk names it.
        let (healthy_root, healthy_root_bytes) =
            composite(1, &[("resident", resident), ("healthy", healthy_leaf)]);

        // The roots are visited in CID order, so pick a faulty root that sorts
        // first: the masked case is the one where its fault is seen before the
        // healthy root can answer.
        let mut chosen = None;
        for n in 0..256 {
            let (leaf, leaf_bytes) = lww(&format!("faulty{n}"));
            let (root, root_bytes) = composite(1, &[("faulty", leaf)]);
            if root < healthy_root {
                chosen = Some((leaf, leaf_bytes, root, root_bytes));
                break;
            }
        }
        let (faulty_leaf, faulty_bytes, faulty_root, faulty_root_bytes) =
            chosen.expect("a faulty root sorting before the healthy one");
        assert!(
            faulty_root < healthy_root,
            "the faulted root is visited first"
        );

        blockstore
            .put(&healthy_root, &healthy_root_bytes)
            .await
            .unwrap();
        blockstore
            .put(&faulty_root, &faulty_root_bytes)
            .await
            .unwrap();
        // `healthy_leaf` is genuinely absent, so the healthy root's walk names
        // it as the dependency it is.
        blockstore.put(&resident, &resident_bytes).await.unwrap();
        blockstore.put(&faulty_leaf, &faulty_bytes).await.unwrap();

        // Both roots carry a truncated window, so both are searched.
        let dag = |doc: &str, peer: &str, leaf: Cid| {
            let mut dag = crate::sync::manager::PendingDag {
                doc_id: doc.to_string(),
                collection_id: "collection1".to_string(),
                head_priority: None,
                creator: "creator".to_string(),
                missing: Default::default(),
                omitted_links: true,
                source_peer: Some(peer.to_string()),
                alternate_providers: Vec::new(),
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
                is_recovery_registered: true,
                inserted_at: web_time::Instant::now(),
                attempts: 0,
                fetch_failures: 0,
                last_fetch_error: None,
                next_retry_at: crate::rt::time::Instant::now(),
                key_arrival_pending: false,
                dispatches: 0,
                incomplete_attempts: 0,
                merge_continuation: false,
                estimates: Default::default(),
                origin: crate::sync::manager::pending::PendingOrigin::Push,
                storage_blocker: None,
            };
            dag.missing.insert(leaf);
            dag
        };
        assert!(
            manager.insert_pending_dag_for_test(faulty_root, dag("doc2", "peer-1", faulty_leaf))
        );
        assert!(manager.insert_pending_dag_for_test(healthy_root, dag("doc2", "peer-2", resident)));
        blockstore.hash_on_read(true);
        blockstore.fail(faulty_root, Fault::Storage);

        let result = manager
            .process_pushlog(
                &PushLogBroadcast::new(
                    "doc2".to_string(),
                    Bytes::from(healthy_leaf.to_bytes()),
                    "collection1".to_string(),
                    "creator2".to_string(),
                    Bytes::copy_from_slice(&healthy_bytes),
                ),
                Some("peer-2"),
                true,
                None,
            )
            .await;
        assert!(
            result.is_ok(),
            "the healthy root's match admits the block, not the other root's fault: {result:?}"
        );
        assert_eq!(blockstore.present_gets.load(Ordering::SeqCst), 1);
    })
    .unwrap();
}

/// An arrival that is stored but whose child's subtree is not complete keeps a
/// waiting root eligible, so the child's missing leaf is still admitted.
#[test]
fn advance_with_a_stored_child_admits_its_missing_leaf() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, _events) = SyncManager::new(
            blockstore.clone(),
            Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
            crate::sync::manager::SyncConfig {
                max_pending_dags: 1,
                max_pending_frontier_per_root: 4,
                ..crate::sync::manager::SyncConfig::default()
            },
        );
        let (leaf, leaf_bytes) = lww("leaf");
        // `arriving` links to a stored child; that child links to `leaf`, which
        // is absent, so the child's subtree is not complete.
        let (child, child_bytes) = composite(1, &[("leaf", leaf)]);
        let (arriving, arriving_bytes) = composite(1, &[("child", child)]);
        let (sibling, sibling_bytes) = lww("sibling");
        let (root, root_bytes) = composite(1, &[("arriving", arriving), ("sibling", sibling)]);
        blockstore.put(&root, &root_bytes).await.unwrap();
        blockstore.put(&arriving, &arriving_bytes).await.unwrap();
        blockstore.put(&child, &child_bytes).await.unwrap();
        let _ = (&leaf_bytes, &sibling_bytes, &root_bytes);

        // A known frontier with both children absent, and no omission yet.
        let mut dag = crate::sync::manager::PendingDag {
            doc_id: "doc1".to_string(),
            collection_id: "collection1".to_string(),
            head_priority: None,
            creator: "creator".to_string(),
            missing: Default::default(),
            omitted_links: false,
            source_peer: Some("peer-1".to_string()),
            alternate_providers: Vec::new(),
            is_explicit_replicator: false,
            explicit_replay_authorization: None,
            is_recovery_registered: true,
            inserted_at: web_time::Instant::now(),
            attempts: 0,
            fetch_failures: 0,
            last_fetch_error: None,
            next_retry_at: crate::rt::time::Instant::now(),
            key_arrival_pending: false,
            dispatches: 0,
            incomplete_attempts: 0,
            merge_continuation: false,
            estimates: Default::default(),
            origin: crate::sync::manager::pending::PendingOrigin::Push,
            storage_blocker: None,
        };
        dag.missing.insert(arriving);
        dag.missing.insert(sibling);
        assert!(manager.insert_pending_dag_for_test(root, dag));

        // The real arrival path: `arriving` lands, its stored child keeps the
        // window from emptying, so nothing else records uncertainty.
        manager
            .retry_pending_dags_waiting_on(&arriving)
            .await
            .unwrap();
        assert!(
            !manager
                .pending_dag_snapshot(&root)
                .unwrap()
                .missing
                .is_empty(),
            "a sibling keeps the window open"
        );
        assert!(
            manager.pending_dag_snapshot(&root).unwrap().omitted_links,
            "a stored child's subtree is not known complete"
        );

        let result = manager
            .process_pushlog(
                &PushLogBroadcast::new(
                    "doc1".to_string(),
                    Bytes::from(leaf.to_bytes()),
                    "collection1".to_string(),
                    "creator1".to_string(),
                    Bytes::copy_from_slice(&leaf_bytes),
                ),
                Some("peer-1"),
                true,
                None,
            )
            .await;
        assert!(
            result.is_ok(),
            "the stored child's missing leaf is still a dependency: {result:?}"
        );
        assert!(blockstore.has(&leaf).await.expect("stored"));
    })
    .unwrap();
}

#[test]
fn a_child_arrival_during_frontier_publication_keeps_its_parent_askable() {
    workers::block_on(async {
        for (pending_doc, offered_doc) in [
            ("doc1", "doc1"),
            ("doc1", "doc2"),
            ("", "doc1"),
            ("doc1", ""),
        ] {
            let blockstore = FaultyBlockstore::new();
            let (manager, mut events) = SyncManager::new(
                blockstore.clone(),
                Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
                crate::sync::manager::SyncConfig {
                    max_pending_dags: 1,
                    max_pending_frontier_per_root: 2,
                    ..crate::sync::manager::SyncConfig::default()
                },
            );
            let (oldest, oldest_bytes) = lww("history");
            let (racing, racing_bytes) = history_link(2, vec![oldest]);
            let (current, current_bytes) = history_link(3, vec![racing]);
            let (sibling, sibling_bytes) = lww("sibling");
            let (root, root_bytes) = composite(1, &[("history", current), ("sibling", sibling)]);
            let (root, root_bytes) = if pending_doc.is_empty() {
                blockstore.put(&root, &root_bytes).await.unwrap();
                collection(&[("doc1", root)])
            } else {
                (root, root_bytes)
            };
            push(&manager, pending_doc, root, &root_bytes).await;
            assert_eq!(manager.pending_dag_count(), 1);
            assert!(!manager.pending_dag_snapshot(&root).unwrap().omitted_links);

            let pause = blockstore.pause_presence(racing);
            let advance = push(&manager, "doc1", current, &current_bytes);
            let arrive = async {
                pause.checked.notified().await;
                // Deliver an already requested block through the validated
                // block-sync store and arrival paths; the new waiter is not yet
                // visible when this notification runs.
                assert!(manager
                    .store_sync_block(&racing, &racing_bytes)
                    .await
                    .unwrap());
                manager
                    .retry_pending_dags_waiting_on(&racing)
                    .await
                    .unwrap();
                pause.resume.notify_one();
            };
            crate::rt::time::timeout(std::time::Duration::from_secs(5), async {
                futures::join!(advance, arrive);
            })
            .await
            .expect("the scheduled child arrival and publication both finish");

            assert!(!manager.pending_dag_missing(&root).contains(&oldest));
            assert!(dag_ready(&mut events).is_empty());
            // The root still owns the last slot. The unindexed history block
            // must enter even though publication raced and no link was skipped.
            push(&manager, offered_doc, oldest, &oldest_bytes).await;
            assert!(blockstore.has(&oldest).await.unwrap());
            assert!(
                dag_ready(&mut events).is_empty(),
                "the sibling is still missing"
            );
            push(&manager, "doc1", sibling, &sibling_bytes).await;
            // The ordinary clock retry reconciles the stale waiter and confirms
            // the complete DAG before handing it to merge.
            let mut ready = dag_ready(&mut events);
            if ready.is_empty() {
                assert!(manager.retry_pending_dag(&root).await.unwrap());
                ready = dag_ready(&mut events);
            }
            assert_eq!(ready, vec![root]);
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.pending_frontier")]
fn a_negative_probe_rechecks_an_omission_and_defers_continuous_changes() {
    workers::block_on(async {
        for twice in [false, true] {
            let blockstore = FaultyBlockstore::new();
            let (manager, _events) = SyncManager::new(
                blockstore.clone(),
                Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
                crate::sync::manager::SyncConfig {
                    max_pending_dags: 1,
                    max_pending_frontier_per_root: 2,
                    ..Default::default()
                },
            );
            let leaves = [lww("history"), lww("other")];
            let (sibling, _) = lww("sibling");
            let (parent, parent_bytes) = history_link(2, vec![leaves[0].0, leaves[1].0]);
            // The sibling leaves one free slot. Use the second link in wire
            // order, which need not match the constructor's input order.
            let links = crate::sync::manager::links::extract_ipld_links(&parent_bytes).unwrap();
            let (child, child_bytes) = leaves
                .into_iter()
                .find(|(cid, _)| *cid == links[1])
                .unwrap();
            let (first, first_bytes) = history_link(3, vec![parent]);
            let head = if twice { first } else { parent };
            let (root, bytes) = composite(1, &[("history", head), ("sibling", sibling)]);
            push(&manager, "doc1", root, &bytes).await;
            assert!(!manager.pending_dag_snapshot(&root).unwrap().omitted_links);

            let pause = blockstore.pause_presence(head);
            let offer = PushLogBroadcast::new(
                "doc1".to_string(),
                Bytes::from(child.to_bytes()),
                "collection1".to_string(),
                "creator1".to_string(),
                Bytes::from(child_bytes),
            );
            let lookup = manager.process_pushlog(&offer, None, true, None);
            let publish = async {
                pause.checked.notified().await;
                let pause = if twice {
                    push(&manager, "doc1", first, &first_bytes).await;
                    let second = blockstore.pause_presence(parent);
                    pause.resume.notify_one();
                    second.checked.notified().await;
                    second
                } else {
                    pause
                };
                push(&manager, "doc1", parent, &parent_bytes).await;
                let dag = manager.pending_dag_snapshot(&root).unwrap();
                assert!(dag.omitted_links);
                assert!(dag.missing.contains(&links[0]));
                assert!(!dag.missing.contains(&child));
                pause.resume.notify_one();
            };
            let (result, ()) = crate::rt::time::timeout(std::time::Duration::from_secs(5), async {
                futures::join!(lookup, publish)
            })
            .await
            .expect("the publication and bounded lookup both finish");
            if twice {
                assert!(matches!(result, Err(Error::PendingDagLookupInconclusive)));
                assert!(!blockstore.has(&child).await.unwrap());
                manager
                    .process_pushlog(&offer, None, true, None)
                    .await
                    .unwrap();
            } else {
                result.unwrap();
            }
            assert!(blockstore.has(&child).await.unwrap());
        }
    })
    .unwrap();
}

#[test]
fn a_negative_probe_rechecks_a_waiter_published_while_suspended() {
    workers::block_on(async {
        let blockstore = FaultyBlockstore::new();
        let (manager, mut events) = SyncManager::new(
            blockstore.clone(),
            Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
            crate::sync::manager::SyncConfig {
                max_pending_dags: 1,
                max_pending_frontier_per_root: 2,
                ..crate::sync::manager::SyncConfig::default()
            },
        );
        let (child, child_bytes) = lww("history");
        let (parent, parent_bytes) = history_link(2, vec![child]);
        let (sibling, sibling_bytes) = lww("sibling");
        let (root, root_bytes) = composite(1, &[("history", parent), ("sibling", sibling)]);
        push(&manager, "doc1", root, &root_bytes).await;
        assert!(!manager.pending_dag_missing(&root).contains(&child));

        let pause = blockstore.pause_presence(parent);
        let admit_child = push(&manager, "doc1", child, &child_bytes);
        let publish_waiter = async {
            pause.checked.notified().await;
            push(&manager, "doc1", parent, &parent_bytes).await;
            assert!(manager.pending_dag_missing(&root).contains(&child));
            pause.resume.notify_one();
        };
        crate::rt::time::timeout(std::time::Duration::from_secs(5), async {
            futures::join!(admit_child, publish_waiter);
        })
        .await
        .expect("the negative probe resumes after the waiter is indexed");

        assert!(blockstore.has(&child).await.unwrap());
        assert!(
            dag_ready(&mut events).is_empty(),
            "sibling is not stored yet"
        );
        push(&manager, "doc1", sibling, &sibling_bytes).await;
        assert_eq!(dag_ready(&mut events), vec![root]);
    })
    .unwrap();
}
