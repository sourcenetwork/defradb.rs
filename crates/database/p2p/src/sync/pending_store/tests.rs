use std::sync::atomic::{AtomicUsize, Ordering};

use super::store::{MAX_QUARANTINED_BYTES, MAX_QUARANTINED_DAGS, QUARANTINE_RETENTION_SECS};
use super::*;
use multihash_codetable::{Code, MultihashDigest};
use storage::corekv::{
    Key, Reader, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryOptions, RetryTxn,
    Store, Txn,
};
use storage::keys::systemstore::{P2PPendingDagKey, P2PQuarantinedDagKey};
use storage::stores::Systemstore;
use storage::RegolithStore;

mod bytes;
mod rewrites;

struct ConflictInjectingStore {
    inner: Arc<RegolithStore>,
    conflict_key: Vec<u8>,
    conflicts_remaining: Arc<AtomicUsize>,
    attempt_calls: Arc<AtomicUsize>,
}

impl storage::corekv::private::Sealed for ConflictInjectingStore {}

#[async_trait]
impl Store for ConflictInjectingStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(
        &self,
        key: &[u8],
        count: u64,
    ) -> storage::corekv::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    fn transaction_stats_handle(&self) -> Option<storage::backends::TransactionStatsHandle> {
        self.inner.transaction_stats_handle()
    }

    async fn new_txn(&self, readonly: bool) -> storage::corekv::Result<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: storage::corekv::RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, storage::corekv::RetryAttemptError> {
        let wrapped = Box::new(InjectCommitConflict {
            inner: attempt,
            store: Arc::clone(&self.inner),
            conflict_key: self.conflict_key.clone(),
            conflicts_remaining: Arc::clone(&self.conflicts_remaining),
            attempt_calls: Arc::clone(&self.attempt_calls),
        });
        self.inner.transact_retry(options, wrapped).await
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}

/// Runs the attempt, then, while a conflict is still owed, commits a write of
/// the key the attempt wrote, so its commit loses.
struct InjectCommitConflict {
    inner: storage::corekv::RetryAttempt,
    store: Arc<RegolithStore>,
    conflict_key: Vec<u8>,
    conflicts_remaining: Arc<AtomicUsize>,
    attempt_calls: Arc<AtomicUsize>,
}

impl RetryAttemptFn for InjectCommitConflict {
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            self.attempt_calls.fetch_add(1, Ordering::SeqCst);
            let output = self.inner.run(retry).await?;
            let owed = self
                .conflicts_remaining
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok();
            if owed {
                let mut competitor = self.store.new_txn(false).await?;
                competitor
                    .set(&self.conflict_key, b"competing write")
                    .await?;
                competitor.commit().await?;
            }
            Ok(output)
        })
    }
}

fn conflict_injecting_store(conflicts: usize) -> (Arc<ConflictInjectingStore>, Arc<AtomicUsize>) {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let key = P2PPendingDagKey::new(cid(b"bounded retry test").to_string()).bytes();
    let mut conflict_key = Vec::with_capacity(1 + key.len());
    conflict_key.push(storage::namespace::Namespace::Systemstore.prefix());
    conflict_key.extend_from_slice(&key);
    let attempts = Arc::new(AtomicUsize::new(0));
    let store = Arc::new(ConflictInjectingStore {
        inner,
        conflict_key,
        conflicts_remaining: Arc::new(AtomicUsize::new(conflicts)),
        attempt_calls: Arc::clone(&attempts),
    });
    (store, attempts)
}

fn record(doc: &str) -> PersistedPendingDag {
    PersistedPendingDag {
        doc_id: doc.to_string(),
        collection_id: "collection".to_string(),
        head_priority: None,
        creator: "creator".to_string(),
        source_peer: Some("peer-1".to_string()),
        alternate_providers: Vec::new(),
        is_explicit_replicator: true,
        explicit_replay_authorization: Some(PersistedReplayAuthorization {
            source_peer_id: "peer-1".to_string(),
            target_peer_id: "peer-2".to_string(),
            collection_id: "collection".to_string(),
            authorizer_did: "did:key:z123".to_string(),
            expires_at: 42,
            capability: Some("signed-capability".to_string()),
        }),
    }
}

/// A head of the scope (`peer-1`, `collection`, `doc`) at `priority`.
fn head(priority: u64) -> PersistedPendingDag {
    PersistedPendingDag {
        head_priority: Some(priority),
        ..record("doc")
    }
}

fn cid(seed: &[u8]) -> Cid {
    Cid::new_v1(0x55, Code::Sha2_256.digest(seed))
}

fn memory_store() -> PendingDagStore {
    PendingDagStore::new(Arc::new(RegolithStore::in_memory().unwrap()))
}

fn view() -> Arc<PersistedView> {
    Arc::new(PersistedView::default())
}

/// A share no test peer reaches, for the tests of the cap alone.
const NO_SHARE: usize = usize::MAX;

async fn register(
    store: &PendingDagStore,
    view: &Arc<PersistedView>,
    root: Cid,
    record: &PersistedPendingDag,
    capacity: usize,
) -> Admission {
    register_over(store, view, root, &[], record, capacity).await
}

/// Registers `root`, which links `parents`.
async fn register_over(
    store: &PendingDagStore,
    view: &Arc<PersistedView>,
    root: Cid,
    parents: &[Cid],
    record: &PersistedPendingDag,
    capacity: usize,
) -> Admission {
    register_within(store, view, root, parents, record, capacity, NO_SHARE).await
}

/// Registers `root`, which links `parents`, under a share of `peer_capacity`
/// records for its peer.
async fn register_within(
    store: &PendingDagStore,
    view: &Arc<PersistedView>,
    root: Cid,
    parents: &[Cid],
    record: &PersistedPendingDag,
    capacity: usize,
    peer_capacity: usize,
) -> Admission {
    store
        .register(
            Registration {
                root,
                parents,
                record,
                capacity: Some(capacity),
                peer_capacity,
            },
            view,
        )
        .await
        .unwrap()
}

fn sorted_roots(records: Vec<(Cid, PersistedPendingDag)>) -> Vec<Cid> {
    let mut roots: Vec<Cid> = records.into_iter().map(|(root, _)| root).collect();
    roots.sort();
    roots
}

#[test]
fn legacy_pending_record_decodes_with_no_alternate_providers() {
    #[derive(Serialize)]
    struct LegacyPendingDag {
        doc_id: String,
        collection_id: String,
        head_priority: Option<u64>,
        creator: String,
        source_peer: Option<String>,
        is_explicit_replicator: bool,
        explicit_replay_authorization: Option<PersistedReplayAuthorization>,
    }

    let bytes = defra_core::cbor::to_vec(&LegacyPendingDag {
        doc_id: "doc".to_string(),
        collection_id: "collection".to_string(),
        head_priority: Some(1),
        creator: "creator".to_string(),
        source_peer: Some("origin".to_string()),
        is_explicit_replicator: true,
        explicit_replay_authorization: None,
    })
    .expect("encode legacy record");

    let decoded = PersistedPendingDag::from_bytes(&bytes).expect("decode legacy record");
    assert_eq!(decoded.source_peer.as_deref(), Some("origin"));
    assert!(decoded.alternate_providers.is_empty());
}

#[nuclei::test]
async fn pending_store_retries_a_commit_conflict_once_then_persists_value() {
    let (root, attempts) = conflict_injecting_store(1);
    let store = PendingDagStore::new(root);
    let root_cid = cid(b"bounded retry test");

    store.put(&root_cid, &record("doc-a")).await.unwrap();

    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    let loaded = store.load_all().await.unwrap();
    assert_eq!(loaded, vec![(root_cid, record("doc-a"))]);
}

#[nuclei::test]
async fn pending_store_conflicts_run_under_the_configured_retry_budget() {
    let (root, attempts) = conflict_injecting_store(2);
    let store = PendingDagStore::new(Arc::clone(&root)).with_max_txn_retries(1);
    let root_cid = cid(b"bounded retry test");

    let error = store.put(&root_cid, &record("doc-a")).await.unwrap_err();

    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(
        matches!(error, Error::Storage(ref message) if message.contains("retry")),
        "unexpected terminal error: {error:?}"
    );
    let key = P2PPendingDagKey::new(root_cid.to_string());
    let txn = Systemstore::new(Arc::clone(&root.inner))
        .new_txn(true)
        .await
        .unwrap();
    assert_eq!(
        txn.get(&key.bytes()).await.unwrap(),
        Some(::bytes::Bytes::from_static(b"competing write"))
    );
    txn.discard();
}

/// A record written with its slot still reads as a registration, so a build
/// that predates slots reads it too.
#[nuclei::test]
async fn a_registered_record_reads_as_the_registration_alone() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let root = cid(b"slotted");
    assert_eq!(
        register(&store, &view(), root, &record("doc"), 4).await,
        Admission::Registered { retired: None }
    );

    let txn = Systemstore::new(inner).new_txn(true).await.unwrap();
    let bytes = txn
        .get(&P2PPendingDagKey::new(root.to_string()).bytes())
        .await
        .unwrap()
        .expect("the record");
    txn.discard();
    assert_eq!(
        PersistedPendingDag::from_bytes(&bytes).unwrap(),
        record("doc")
    );
    assert_eq!(store.load_all().await.unwrap(), vec![(root, record("doc"))]);
}

/// The cap is hard: with every slot held a new root is refused and nothing
/// is written; a discharge frees its slot for the next root.
#[nuclei::test]
async fn the_cap_refuses_a_new_root_until_a_slot_frees() {
    let store = memory_store();
    let view = view();
    let (a, b, c) = (cid(b"a"), cid(b"b"), cid(b"c"));
    assert_eq!(
        register(&store, &view, a, &record("doc-a"), 2).await,
        Admission::Registered { retired: None }
    );
    assert_eq!(
        register(&store, &view, b, &record("doc-b"), 2).await,
        Admission::Registered { retired: None }
    );
    assert_eq!(
        register(&store, &view, c, &record("doc-c"), 2).await,
        Admission::AtCapacity
    );
    assert_eq!(sorted_roots(store.load_all().await.unwrap()), {
        let mut roots = vec![a, b];
        roots.sort();
        roots
    });
    assert!(!view.contains(&c));

    assert_eq!(
        register(&store, &view, a, &record("doc-a"), 2).await,
        Admission::Registered { retired: None },
        "a root that holds a record keeps its slot"
    );

    assert!(store.remove(&a, &view).await.unwrap());
    assert!(!store.remove(&a, &view).await.unwrap(), "already gone");
    assert_eq!(
        register(&store, &view, c, &record("doc-c"), 2).await,
        Admission::Registered { retired: None }
    );
    assert!(view.contains(&b) && view.contains(&c) && !view.contains(&a));
    assert_eq!(view.len(), 2);
}

/// Concurrent registrations of new roots never hold more slots than the cap:
/// each slot read is validated, so two that claim one slot do not both
/// commit.
#[nuclei::test(threads = 4)]
async fn concurrent_registrations_never_exceed_the_cap() {
    let store = Arc::new(memory_store().with_max_txn_retries(64));
    let view = view();
    let mut tasks = Vec::new();
    for index in 0..16u32 {
        let store = Arc::clone(&store);
        let view = Arc::clone(&view);
        tasks.push(crate::rt::spawn(async move {
            let root = cid(&index.to_be_bytes());
            let record = record(&format!("doc-{index}"));
            store
                .register(
                    Registration {
                        root,
                        parents: &[],
                        record: &record,
                        capacity: Some(4),
                        peer_capacity: NO_SHARE,
                    },
                    &view,
                )
                .await
                .unwrap()
        }));
    }
    let mut registered = 0;
    for task in tasks {
        match task.join().await.unwrap() {
            Admission::Registered { .. } => registered += 1,
            Admission::AtCapacity => {}
            Admission::AtPeerCapacity => panic!("no share binds"),
        }
    }
    assert_eq!(registered, 4);
    assert_eq!(store.load_all().await.unwrap().len(), 4);
    assert_eq!(view.len(), 4);
}

/// Within a sender scope a head retires the current head it links as a
/// parent and takes over its slot even at the cap. A head that does not link
/// it, older or a sibling, keeps a record and a slot of its own.
#[nuclei::test]
async fn a_head_retires_the_current_head_it_links_and_takes_its_slot() {
    let store = memory_store();
    let view = view();
    let (old, new, sibling) = (cid(b"old"), cid(b"new"), cid(b"sibling"));
    assert_eq!(
        register(&store, &view, old, &head(1), 1).await,
        Admission::Registered { retired: None }
    );
    assert_eq!(
        register_over(&store, &view, new, &[old], &head(2), 1).await,
        Admission::Registered { retired: Some(old) }
    );
    assert_eq!(store.load_all().await.unwrap(), vec![(new, head(2))]);
    assert!(view.contains(&new) && !view.contains(&old));

    assert_eq!(
        register(&store, &view, old, &head(1), 1).await,
        Admission::AtCapacity,
        "an older head the current one may not link needs a slot of its own"
    );
    assert_eq!(
        register_over(&store, &view, sibling, &[old], &head(2), 3).await,
        Admission::Registered { retired: None }
    );
    assert_eq!(
        register(&store, &view, old, &head(1), 3).await,
        Admission::Registered { retired: None }
    );
    assert_eq!(
        sorted_roots(store.load_all().await.unwrap()),
        sorted_roots(vec![(old, head(1)), (new, head(2)), (sibling, head(2))]),
        "a sibling never retires the current head, and a lower head is never covered"
    );
}

/// Concurrent siblings of one sender scope that all link its current head:
/// the scope's durable head is read and written by every registration of the
/// scope, so the engine orders them. The first to commit retires the parent;
/// every sibling keeps its record, and a merge head that links them all
/// retires only the current one.
#[nuclei::test(threads = 4)]
async fn concurrent_siblings_of_one_scope_each_keep_their_record() {
    let store = Arc::new(memory_store().with_max_txn_retries(64));
    let view = view();
    let base = cid(b"head-1");
    assert_eq!(
        register(&store, &view, base, &head(1), 9).await,
        Admission::Registered { retired: None }
    );
    let siblings: Vec<Cid> = (2..10u32)
        .map(|index| cid(format!("head-{index}").as_bytes()))
        .collect();
    let mut tasks = Vec::new();
    for root in siblings.iter().copied() {
        let store = Arc::clone(&store);
        let view = Arc::clone(&view);
        tasks.push(crate::rt::spawn(async move {
            let record = head(2);
            store
                .register(
                    Registration {
                        root,
                        parents: &[base],
                        record: &record,
                        capacity: Some(9),
                        peer_capacity: NO_SHARE,
                    },
                    &view,
                )
                .await
                .unwrap()
        }));
    }
    for task in tasks {
        assert!(matches!(
            task.join().await.unwrap(),
            Admission::Registered { .. }
        ));
    }
    let mut expected = siblings.clone();
    expected.sort();
    assert_eq!(sorted_roots(store.load_all().await.unwrap()), expected);

    let merge = cid(b"merge");
    assert!(matches!(
        register_over(&store, &view, merge, &siblings, &head(3), 9).await,
        Admission::Registered { retired: Some(_) }
    ));
    let roots = sorted_roots(store.load_all().await.unwrap());
    assert_eq!(roots.len(), siblings.len());
    assert!(roots.contains(&merge) && !roots.contains(&base));
    assert_eq!(view.len(), siblings.len());
}

/// A peer holds at most its share of the records: a root new to the store is
/// refused at the share and nothing is written, a newer head of a scope
/// takes over the older head's place in the share, and a discharge gives the
/// place back.
#[nuclei::test]
async fn a_peer_holds_its_share_and_a_discharge_gives_a_place_back() {
    let store = memory_store();
    let view = view();
    let (old, new, other) = (cid(b"old"), cid(b"new"), cid(b"other"));
    assert_eq!(
        register_within(&store, &view, old, &[], &head(1), 4, 1).await,
        Admission::Registered { retired: None }
    );
    assert_eq!(
        register_within(&store, &view, new, &[old], &head(2), 4, 1).await,
        Admission::Registered { retired: Some(old) },
        "a newer head takes over the older head's place"
    );
    assert_eq!(
        register_within(&store, &view, other, &[], &record("doc-other"), 4, 1).await,
        Admission::AtPeerCapacity
    );
    assert_eq!(store.load_all().await.unwrap(), vec![(new, head(2))]);
    let other_peer = PersistedPendingDag {
        source_peer: Some("peer-2".to_string()),
        ..record("doc-other")
    };
    assert_eq!(
        register_within(&store, &view, other, &[], &other_peer, 4, 1).await,
        Admission::Registered { retired: None },
        "another peer has a share of its own"
    );

    assert!(store.remove(&new, &view).await.unwrap());
    let third = cid(b"third");
    assert_eq!(
        register_within(&store, &view, third, &[], &record("doc-third"), 4, 1).await,
        Admission::Registered { retired: None }
    );
}

/// Commits a registration of its own root, of the same peer, between the
/// first attempt of the transition it runs and that attempt's commit, as a
/// registration that ran at the same moment would.
struct RegistersBeside {
    inner: Arc<RegolithStore>,
    root: Cid,
    record: PersistedPendingDag,
    view: Arc<PersistedView>,
    owed: Arc<std::sync::atomic::AtomicBool>,
    attempt_calls: Arc<AtomicUsize>,
}

impl storage::corekv::private::Sealed for RegistersBeside {}

#[async_trait]
impl Store for RegistersBeside {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(
        &self,
        key: &[u8],
        count: u64,
    ) -> storage::corekv::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    fn transaction_stats_handle(&self) -> Option<storage::backends::TransactionStatsHandle> {
        self.inner.transaction_stats_handle()
    }

    async fn new_txn(&self, readonly: bool) -> storage::corekv::Result<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: storage::corekv::RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, storage::corekv::RetryAttemptError> {
        let wrapped = Box::new(RegisterBeside {
            inner: attempt,
            store: Arc::clone(&self.inner),
            root: self.root,
            record: self.record.clone(),
            view: Arc::clone(&self.view),
            owed: Arc::clone(&self.owed),
            attempt_calls: Arc::clone(&self.attempt_calls),
        });
        self.inner.transact_retry(options, wrapped).await
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}

struct RegisterBeside {
    inner: storage::corekv::RetryAttempt,
    store: Arc<RegolithStore>,
    root: Cid,
    record: PersistedPendingDag,
    view: Arc<PersistedView>,
    owed: Arc<std::sync::atomic::AtomicBool>,
    attempt_calls: Arc<AtomicUsize>,
}

impl RetryAttemptFn for RegisterBeside {
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            self.attempt_calls.fetch_add(1, Ordering::SeqCst);
            let output = self.inner.run(retry).await?;
            if self.owed.swap(false, Ordering::SeqCst) {
                let beside = PendingDagStore::new(Arc::clone(&self.store));
                assert_eq!(
                    register_within(&beside, &self.view, self.root, &[], &self.record, 4, 1).await,
                    Admission::Registered { retired: None },
                    "the registration beside it runs first and commits"
                );
            }
            Ok(output)
        })
    }
}

/// Two registrations of one peer that run at the same moment both read the
/// peer's count before either commits. The read is validated, so the one
/// that commits second runs again, reads the count the other wrote, and is
/// refused at the share: the peer never holds more than its share.
#[nuclei::test]
async fn a_registration_beside_another_of_its_peer_is_refused_at_the_share() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let view = view();
    let (first, beside) = (cid(b"first"), cid(b"beside"));
    let attempts = Arc::new(AtomicUsize::new(0));
    let store = PendingDagStore::new(Arc::new(RegistersBeside {
        inner: Arc::clone(&inner),
        root: beside,
        record: record("doc-beside"),
        view: Arc::clone(&view),
        owed: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        attempt_calls: Arc::clone(&attempts),
    }));

    assert_eq!(
        register_within(&store, &view, first, &[], &record("doc-first"), 4, 1).await,
        Admission::AtPeerCapacity,
        "a peer with a share of one holds one record"
    );
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "the first attempt read the count the registration beside it wrote"
    );
    assert_eq!(
        PendingDagStore::new(inner).load_all().await.unwrap(),
        vec![(beside, record("doc-beside"))]
    );
}

/// A quarantine moves the root out of the live keyspace in one transaction and
/// counts once however often it is repeated. It keeps the root's slot and its
/// peer's charge: a peer that fails a merge must not refill its own allowance
/// by doing so, one deterministic rejection at a time.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.admission")]
async fn quarantine_moves_the_root_and_counts_it_once() {
    let store = memory_store();
    let view = view();
    let root = cid(b"rejected");
    assert_eq!(
        register(&store, &view, root, &record("doc"), 1).await,
        Admission::Registered { retired: None }
    );

    let entry = quarantined("doc", "unique constraint violation");
    assert!(!store.quarantine(&root, &entry, &view).await.unwrap());
    assert!(store.quarantine(&root, &entry, &view).await.unwrap());

    assert!(store.load_all().await.unwrap().is_empty());
    assert!(store.is_quarantined(&root).await.unwrap());
    assert!(!view.contains(&root));
    assert_eq!(view.quarantined(), 1);
    assert_eq!(
        register(&store, &view, cid(b"next"), &record("doc-next"), 1).await,
        Admission::AtCapacity,
        "a quarantined root keeps the slot it held"
    );
    // It keeps its peer's charge too: with a share of one, the same peer is
    // still at its limit even though a slot is free.
    assert_eq!(
        register_within(
            &store,
            &view,
            cid(b"other"),
            &[],
            &record("doc-other"),
            8,
            1
        )
        .await,
        Admission::AtPeerCapacity,
        "a quarantined root keeps its share"
    );
}

/// Quarantine is bounded: the oldest records are dropped so the keyspace cannot
/// grow without limit, one deterministic rejection at a time.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.count")]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.bytes")]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.eviction")]
async fn quarantine_is_bounded_and_drops_the_oldest() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(inner.clone());
    let view = view();
    // Every record is far larger than the byte budget allows for more than one,
    // so the byte bound is what has to evict here.
    let big = "x".repeat(MAX_QUARANTINED_BYTES / 3);
    let mut roots = Vec::new();
    for n in 0..4u8 {
        let root = cid(&[n]);
        let entry = PersistedQuarantinedDag {
            slot: None,
            record: record(&format!("doc-{n}")),
            reason: big.clone(),
            // Increasing stamps, so the oldest is well defined.
            quarantined_at_unix_secs: n as u64 + 1,
        };
        store.quarantine(&root, &entry, &view).await.unwrap();
        roots.push(root);
    }

    let kept = store.load_quarantined().await.unwrap();
    assert!(
        kept.len() < roots.len(),
        "the store does not keep every record: {} kept",
        kept.len()
    );
    let total = quarantine_bytes(&inner).await;
    assert!(
        total <= MAX_QUARANTINED_BYTES,
        "the byte budget holds: {total} bytes"
    );
    assert!(
        !store.is_quarantined(&roots[0]).await.unwrap(),
        "the oldest record was the one dropped"
    );

    // The count bound holds on its own, with records small enough that bytes
    // are never the constraint.
    let store = memory_store();
    let view = super::tests::view();
    for n in 0..(MAX_QUARANTINED_DAGS + 3) {
        let root = cid(&(n as u64).to_be_bytes()[..8]);
        let entry = PersistedQuarantinedDag {
            slot: None,
            record: record(&format!("doc-{n}")),
            reason: "small".to_string(),
            quarantined_at_unix_secs: n as u64,
        };
        store.quarantine(&root, &entry, &view).await.unwrap();
    }
    assert_eq!(
        store.load_quarantined().await.unwrap().len(),
        MAX_QUARANTINED_DAGS,
        "the count bound holds"
    );
}

/// A replacement in an overbound legacy store can evict more than a batch.
/// The oldest eligible stamp sorts last by key, and the cutoff breaks a tie.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.count")]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.eviction")]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.replacement")]
async fn legacy_eviction_keeps_newest_by_stamp_then_key() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let view = view();
    let mut roots: Vec<_> = (0..2 * MAX_QUARANTINED_DAGS + 1)
        .map(|i| cid(&(i as u64).to_be_bytes()))
        .collect();
    roots.sort_by_cached_key(|root| root.to_string());
    let last = roots.len() - 1;
    let first_kept = MAX_QUARANTINED_DAGS + 1;
    let mut entry = quarantined("doc", "legacy");
    let mut txn = Systemstore::new(inner).new_txn(false).await.unwrap();
    for (i, root) in roots.iter().enumerate() {
        entry.quarantined_at_unix_secs = match i {
            0 => 1, // The replacement is the oldest but is not a victim.
            i if i == last => 2,
            i if i <= first_kept => 3,
            _ => 4,
        };
        let key = storage::keys::systemstore::P2PQuarantinedDagKey::new(root.to_string()).bytes();
        txn.set(&key, &entry.to_bytes().unwrap()).await.unwrap();
    }
    txn.commit().await.unwrap();

    let replaced = roots[0];
    store.quarantine(&replaced, &entry, &view).await.unwrap();

    let kept: std::collections::BTreeSet<_> = store
        .load_quarantined()
        .await
        .unwrap()
        .into_iter()
        .map(|(root, _)| root)
        .collect();
    let expected = std::iter::once(replaced)
        .chain(roots[first_kept..last].iter().copied())
        .collect();
    assert_eq!(kept, expected, "eviction stops at the count cap");
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.eviction")]
async fn eviction_drops_unreadable_evidence_before_epoch_evidence() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    // Breaking a timestamp tie by key would evict the readable row.
    let mut roots = [cid(b"epoch candidate"), cid(b"unreadable candidate")];
    roots.sort_by_key(|root| root.to_string());
    let [epoch, bad] = roots;
    let incoming = cid(b"incoming");
    let entry = quarantined("incoming", "terminal");
    let footprint = P2PQuarantinedDagKey::new(incoming.to_string())
        .bytes()
        .len()
        + encode_evidence(&entry).unwrap().len();
    write_raw_evidence(
        &inner,
        &epoch,
        &evidence_of_size(&epoch, 0, MAX_QUARANTINED_BYTES - footprint),
    )
    .await;
    let mut txn = Systemstore::new(inner).new_txn(false).await.unwrap();
    txn.set(&P2PQuarantinedDagKey::new(bad.to_string()).bytes(), b"\xff")
        .await
        .unwrap();
    txn.commit().await.unwrap();

    store.quarantine(&incoming, &entry, &view()).await.unwrap();
    assert!(store.is_quarantined(&incoming).await.unwrap());
    assert!(store.is_quarantined(&epoch).await.unwrap());
    assert!(!store.is_quarantined(&bad).await.unwrap());
}

/// Removing a root's quarantine record returns the capacity it was holding,
/// exactly once, so a legitimate admission is not refused forever.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.admission")]
async fn quarantine_removal_returns_capacity_once() {
    let store = memory_store();
    let view = view();
    let root = cid(b"held");
    assert_eq!(
        register(&store, &view, root, &record("doc"), 1).await,
        Admission::Registered { retired: None }
    );
    store
        .quarantine(&root, &quarantined("doc", "terminal"), &view)
        .await
        .unwrap();
    // Held while quarantined.
    assert_eq!(
        register(&store, &view, cid(b"next"), &record("doc-next"), 1).await,
        Admission::AtCapacity,
    );

    store.remove_quarantined(&root, &view).await.unwrap();
    assert!(!store.is_quarantined(&root).await.unwrap());
    assert_eq!(
        register(&store, &view, cid(b"next"), &record("doc-next"), 1).await,
        Admission::Registered { retired: None },
        "the removed root's slot is free again"
    );
    // Removing it again frees nothing that is already free.
    store.remove_quarantined(&root, &view).await.unwrap();
    assert_eq!(
        register(&store, &view, cid(b"third"), &record("doc-third"), 1).await,
        Admission::AtCapacity,
        "capacity is returned once, not twice"
    );
}

/// A re-push of a quarantined root reuses the slot and charge it already holds,
/// rather than taking a second.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.removal")]
async fn quarantine_repush_reuses_its_charge() {
    let store = memory_store();
    let view = view();
    let root = cid(b"repush");
    assert_eq!(
        register_within(&store, &view, root, &[], &record("doc"), 1, 1).await,
        Admission::Registered { retired: None }
    );
    store
        .quarantine(&root, &quarantined("doc", "terminal"), &view)
        .await
        .unwrap();

    // The same CID pushes again: it must not need a second slot or charge.
    assert_eq!(
        register_within(&store, &view, root, &[], &record("doc"), 1, 1).await,
        Admission::Registered { retired: None },
        "the quarantined root's admission is reused"
    );
    // It reuses the slot it already held, so no second slot was taken: the
    // store still has exactly the one record for this root.
    assert_eq!(
        store.load_all().await.unwrap().len(),
        1,
        "the root never owns two records"
    );
    assert!(
        store.is_quarantined(&root).await.unwrap(),
        "its evidence is still kept"
    );

    assert!(store.remove(&root, &view).await.unwrap());
    let probe = cid(b"probe");
    let next = record("doc-probe");
    assert_eq!(
        register(&store, &view, probe, &next, 1).await,
        Admission::AtCapacity,
        "evidence still holds the slot after the live root is removed"
    );
    assert_eq!(
        register_within(&store, &view, probe, &[], &next, 2, 1).await,
        Admission::AtPeerCapacity,
        "evidence still holds the charge"
    );
    store.remove_quarantined(&root, &view).await.unwrap();
    assert_eq!(
        register_within(&store, &view, probe, &[], &next, 1, 1).await,
        Admission::Registered { retired: None },
        "removing the last claim returns both"
    );
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
async fn evidence_with_a_slot_but_no_payer_cannot_admit_a_repush() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let view = view();
    let root = cid(b"unpaid slot");
    let mut entry = quarantined("doc", "terminal");
    entry.slot = Some(0);
    write_raw_evidence(&inner, &root, &entry).await;
    assert_eq!(
        register_within(&store, &view, root, &[], &entry.record, 1, 1).await,
        Admission::AtPeerCapacity
    );
    assert!(store.restorable(&root).await.unwrap().is_none());
    assert!(store.load_all().await.unwrap().is_empty());
    assert!(store.is_quarantined(&root).await.unwrap());
    assert_eq!(
        register_within(&store, &view, cid(b"other"), &[], &record("other"), 1, 1).await,
        Admission::Registered { retired: None }
    );
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.ownership")]
async fn repush_restores_a_missing_evidence_slot_marker() {
    for has_live_claim in [false, true] {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let store = PendingDagStore::new(Arc::clone(&inner));
        let view = view();
        let root = cid(b"repush with missing marker");
        let entry = quarantined("doc", "terminal");
        assert_eq!(
            register_within(&store, &view, root, &[], &entry.record, 1, 1).await,
            Admission::Registered { retired: None }
        );
        store.quarantine(&root, &entry, &view).await.unwrap();
        if has_live_claim {
            assert_eq!(
                register_within(&store, &view, root, &[], &entry.record, 1, 1).await,
                Admission::Registered { retired: None }
            );
        }

        let systemstore = Systemstore::new(inner);
        let key = b"/p2p/pending_dag_slot/0";
        let mut txn = systemstore.new_txn(false).await.unwrap();
        txn.delete(key).await.unwrap();
        txn.commit().await.unwrap();

        assert_eq!(
            register_within(&store, &view, root, &[], &entry.record, 1, 1).await,
            Admission::Registered { retired: None },
            "a missing marker does not cost a second share"
        );
        let txn = systemstore.new_txn(true).await.unwrap();
        assert_eq!(
            txn.get(key).await.unwrap().as_deref(),
            Some(root.to_bytes().as_slice()),
            "the re-push restores the slot with live claim: {has_live_claim}"
        );
        txn.discard();
    }
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.ownership")]
async fn repush_does_not_restore_the_marker_of_an_unused_slot() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let view = view();
    let root = cid(b"repush with a different live slot");
    let mut entry = quarantined("doc", "terminal");
    assert_eq!(
        register_within(&store, &view, root, &[], &entry.record, 1, 1).await,
        Admission::Registered { retired: None }
    );
    entry.slot = Some(1);
    write_raw_evidence(&inner, &root, &entry).await;

    assert_eq!(
        register_within(&store, &view, root, &[], &entry.record, 2, 1).await,
        Admission::Registered { retired: None }
    );
    let mut unrelated = record("unrelated");
    unrelated.source_peer = Some("peer-2".to_owned());
    assert_eq!(
        register_within(&store, &view, cid(b"next root"), &[], &unrelated, 2, 1).await,
        Admission::Registered { retired: None },
        "the unused evidence slot remains available to a new root"
    );
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.ownership")]
async fn repush_refuses_evidence_naming_another_roots_slot() {
    for has_live_claim in [false, true] {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let store = PendingDagStore::new(Arc::clone(&inner));
        let view = view();
        let owner = cid(b"slot owner");
        assert_eq!(
            register_within(&store, &view, owner, &[], &record("owner"), 1, 1).await,
            Admission::Registered { retired: None }
        );
        let owner_evidence = quarantined("owner", "terminal");
        store
            .quarantine(&owner, &owner_evidence, &view)
            .await
            .unwrap();
        assert_eq!(
            register_within(&store, &view, owner, &[], &owner_evidence.record, 1, 1).await,
            Admission::Registered { retired: None }
        );

        let stale = cid(b"stale claim");
        let mut entry = quarantined("stale", "terminal");
        entry.record.source_peer = Some("peer-2".to_owned());
        if has_live_claim {
            assert_eq!(
                register_within(&store, &view, stale, &[], &entry.record, 2, 1).await,
                Admission::Registered { retired: None }
            );
        }
        entry.slot = Some(0);
        write_raw_evidence(&inner, &stale, &entry).await;
        let systemstore = Systemstore::new(inner);
        let keys = [
            P2PPendingDagKey::new(stale.to_string()).bytes(),
            P2PPendingDagKey::new(owner.to_string()).bytes(),
            P2PQuarantinedDagKey::new(stale.to_string()).bytes(),
            P2PQuarantinedDagKey::new(owner.to_string()).bytes(),
            b"/p2p/pending_dag_slot/0".to_vec(),
            b"/p2p/pending_dag_slot/1".to_vec(),
        ];
        let txn = systemstore.new_txn(true).await.unwrap();
        let mut before = Vec::with_capacity(keys.len());
        for key in &keys {
            before.push(txn.get(key).await.unwrap());
        }
        assert_eq!(before[0].is_some(), has_live_claim);
        assert_eq!(before[4].as_deref(), Some(owner.to_bytes().as_slice()));
        txn.discard();

        let error = store
            .register(
                Registration {
                    root: stale,
                    parents: &[],
                    record: &entry.record,
                    capacity: Some(2),
                    peer_capacity: 1,
                },
                &view,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&error, Error::Storage(message) if message.contains("owned by another root")),
            "{error}"
        );
        let txn = systemstore.new_txn(true).await.unwrap();
        for (key, previous) in keys.iter().zip(before) {
            assert_eq!(txn.get(key).await.unwrap(), previous, "key {key:?}");
        }
        txn.discard();

        assert_eq!(
            register_within(
                &store,
                &view,
                cid(b"owner probe"),
                &[],
                &record("probe"),
                2,
                1
            )
            .await,
            Admission::AtPeerCapacity,
            "the original owner keeps its share"
        );
        let expected = if has_live_claim {
            Admission::AtPeerCapacity
        } else {
            Admission::Registered { retired: None }
        };
        assert_eq!(
            register_within(&store, &view, cid(b"stale probe"), &[], &entry.record, 2, 1).await,
            expected,
            "the refused re-push did not change the existing charge"
        );
    }
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
async fn a_zero_cutoff_keeps_epoch_evidence_but_not_an_unreadable_time() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let epoch = cid(b"epoch");
    let bad = cid(b"unreadable time");
    let mut entry = quarantined("epoch", "terminal");
    entry.quarantined_at_unix_secs = 0;
    write_raw_evidence(&inner, &epoch, &entry).await;
    let mut txn = Systemstore::new(inner).new_txn(false).await.unwrap();
    txn.set(&P2PQuarantinedDagKey::new(bad.to_string()).bytes(), b"bad")
        .await
        .unwrap();
    txn.commit().await.unwrap();
    assert_eq!(
        store
            .expire_quarantined(QUARANTINE_RETENTION_SECS, &view())
            .await
            .unwrap(),
        1
    );
    assert!(store.is_quarantined(&epoch).await.unwrap());
    assert!(!store.is_quarantined(&bad).await.unwrap());
}

/// Evidence older than the retention period is dropped, and its root's capacity
/// comes back with it, so a peer that reached its share can be served again.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
async fn expired_quarantine_returns_capacity() {
    let store = memory_store();
    let view = view();
    let root = cid(b"stale");
    assert_eq!(
        register(&store, &view, root, &record("doc"), 1).await,
        Admission::Registered { retired: None }
    );
    let mut entry = quarantined("doc", "terminal");
    // Old enough to expire.
    entry.quarantined_at_unix_secs = 1;
    store.quarantine(&root, &entry, &view).await.unwrap();
    assert_eq!(
        register(&store, &view, cid(b"next"), &record("doc-next"), 1).await,
        Admission::AtCapacity,
    );

    let dropped = store
        .expire_quarantined(QUARANTINE_RETENTION_SECS + 2, &view)
        .await
        .unwrap();
    assert_eq!(dropped, 1);
    assert!(!store.is_quarantined(&root).await.unwrap());
    assert_eq!(
        register(&store, &view, cid(b"next"), &record("doc-next"), 1).await,
        Admission::Registered { retired: None },
        "the expired root's slot is free again"
    );

    // A fresh record is not expired by the same pass.
    let fresh = cid(b"fresh");
    assert_eq!(
        register(&store, &view, fresh, &record("doc-fresh"), 4).await,
        Admission::Registered { retired: None }
    );
    store
        .quarantine(&fresh, &quarantined("doc-fresh", "terminal"), &view)
        .await
        .unwrap();
    // The same sweep time, now that only the fresh record remains, drops
    // nothing: it is younger than the retention window at that instant.
    assert_eq!(
        store
            .expire_quarantined(QUARANTINE_RETENTION_SECS + 2, &view)
            .await
            .unwrap(),
        0,
        "recent evidence is kept"
    );
    assert!(store.is_quarantined(&fresh).await.unwrap());
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.legacy")]
async fn retention_discards_oversized_middle_row_without_evicting_valid_evidence() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let view = view();
    let now = QUARANTINE_RETENTION_SECS + 3;
    let other = cid(b"oldest valid evidence");
    let mut entry = quarantined("other", "terminal");
    entry.quarantined_at_unix_secs = now - 2;
    assert_eq!(
        register_within(&store, &view, other, &[], &entry.record, 1, 1).await,
        Admission::Registered { retired: None }
    );
    store.quarantine(&other, &entry, &view).await.unwrap();

    // Keep the oldest paid row below an oversized row and below the newest
    // eligible row. Planning from the newest without the size prefilter
    // would stop at the oversized row and move the floor above the paid row.
    // Fill the count budget with eligible rows, so this also checks that
    // the oversized row does not use up one of the candidate places.
    entry.quarantined_at_unix_secs = now;
    let value = entry.to_bytes().unwrap();
    let mut txn = Systemstore::new(Arc::clone(&inner))
        .new_txn(false)
        .await
        .unwrap();
    for i in 0..MAX_QUARANTINED_DAGS - 1 {
        let newest = cid(&(i as u64).to_be_bytes());
        let key = P2PQuarantinedDagKey::new(newest.to_string()).bytes();
        txn.set(&key, &value).await.unwrap();
    }
    txn.commit().await.unwrap();
    let oversized = cid(b"middle oversized evidence");
    {
        let diagnostic = "terminal merge diagnostic\n";
        let mut large = quarantined("legacy doc", "terminal");
        large.reason = diagnostic.repeat(MAX_QUARANTINED_BYTES.div_ceil(diagnostic.len()));
        large.quarantined_at_unix_secs = now - 1;
        write_raw_evidence(&inner, &oversized, &large).await;
    }

    assert_eq!(store.expire_quarantined(now, &view).await.unwrap(), 1);
    assert!(!store.is_quarantined(&oversized).await.unwrap());
    assert!(store.is_quarantined(&other).await.unwrap());
    assert_eq!(
        store.quarantined_count().await.unwrap(),
        MAX_QUARANTINED_DAGS
    );
    let probe = cid(b"probe");
    let record = record("probe");
    assert_eq!(
        register(&store, &view, probe, &record, 1).await,
        Admission::AtCapacity,
        "the other root's evidence retains its slot"
    );
    assert_eq!(
        register_within(&store, &view, probe, &[], &record, 2, 1).await,
        Admission::AtPeerCapacity,
        "the other root's evidence retains its share"
    );
}

/// An unreadable live row may still be an admitted re-push. It keeps its
/// capacity without preventing expiry of its evidence or the next record.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
async fn expiry_preserves_unreadable_live_capacity() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let view = view();
    let mut roots = [cid(b"paid"), cid(b"neighbor")];
    roots.sort_by_cached_key(|root| root.to_string());
    let [root, neighbor] = roots;
    let mut stale = quarantined("doc", "terminal");
    stale.quarantined_at_unix_secs = 1;
    assert_eq!(
        register_within(&store, &view, root, &[], &stale.record, 1, 1).await,
        Admission::Registered { retired: None }
    );
    store.quarantine(&root, &stale, &view).await.unwrap();
    assert_eq!(
        register_within(&store, &view, root, &[], &stale.record, 1, 1).await,
        Admission::Registered { retired: None }
    );
    store.quarantine(&neighbor, &stale, &view).await.unwrap();

    let live_key = P2PPendingDagKey::new(root.to_string()).bytes();
    let corrupt = [0xff];
    let systemstore = Systemstore::new(inner);
    let mut txn = systemstore.new_txn(false).await.unwrap();
    txn.set(&live_key, &corrupt).await.unwrap();
    txn.commit().await.unwrap();

    assert_eq!(
        store
            .expire_quarantined(QUARANTINE_RETENTION_SECS + 2, &view)
            .await
            .unwrap(),
        2
    );
    assert!(!store.is_quarantined(&root).await.unwrap());
    assert!(!store.is_quarantined(&neighbor).await.unwrap());
    let txn = systemstore.new_txn(true).await.unwrap();
    assert_eq!(
        txn.get(&live_key).await.unwrap().as_deref(),
        Some(corrupt.as_slice()),
        "the unreadable live row was left untouched"
    );
    txn.discard();

    let probe = cid(b"probe");
    let next = record("doc-probe");
    assert_eq!(
        register(&store, &view, probe, &next, 1).await,
        Admission::AtCapacity,
        "the unreadable live row still holds the slot"
    );
    assert_eq!(
        register_within(&store, &view, probe, &[], &next, 2, 1).await,
        Admission::AtPeerCapacity,
        "the unreadable live row still holds the charge"
    );
}

/// A replacement is never its own victim: it is credited for what it adds, and
/// if the budget is still over, the next-oldest record goes instead.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.bytes")]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.replacement")]
async fn a_replacement_evicts_another_record_not_itself() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(inner.clone());
    let view = view();
    // Two records fill most of the budget; the middle one is the replacement.
    let half = "x".repeat(MAX_QUARANTINED_BYTES / 2 - 2048);
    let entry = |stamp: u64, reason: &str| PersistedQuarantinedDag {
        slot: None,
        record: record("doc"),
        reason: reason.to_string(),
        quarantined_at_unix_secs: stamp,
    };

    // The record being replaced is the oldest, so a naive victim pick would
    // choose it.
    let replaced = cid(b"replaced");
    store
        .quarantine(&replaced, &entry(1, &half), &view)
        .await
        .unwrap();
    let other = cid(b"other");
    store
        .quarantine(&other, &entry(2, &half), &view)
        .await
        .unwrap();

    // Grow the oldest record: it must survive, and the other one must go.
    store
        .quarantine(&replaced, &entry(1, &format!("{half}{half}")), &view)
        .await
        .unwrap();

    assert!(
        store.is_quarantined(&replaced).await.unwrap(),
        "the replacement survives"
    );
    assert!(
        !store.is_quarantined(&other).await.unwrap(),
        "another record was evicted to make room"
    );
    let total = quarantine_bytes(&inner).await;
    assert!(
        total <= MAX_QUARANTINED_BYTES,
        "keys plus values fit the budget: {total} bytes"
    );
}

/// Evidence with no slot is not paid capacity: a re-push takes normal admission,
/// and the slot it acquires is returned when the evidence goes.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.removal")]
async fn slotless_repush_returns_its_slot_after_evidence_expires() {
    let store = memory_store();
    let view = view();
    let root = cid(b"slotless");
    // Evidence written with no slot, as a deferred gossip head would be.
    let mut entry = quarantined("doc", "terminal");
    entry.slot = None;
    entry.quarantined_at_unix_secs = 1;
    store.quarantine(&root, &entry, &view).await.unwrap();
    assert_eq!(
        register(&store, &view, root, &record("doc"), 1).await,
        Admission::Registered { retired: None },
        "it takes real capacity"
    );

    store.remove(&root, &view).await.unwrap();
    assert_eq!(
        store
            .expire_quarantined(QUARANTINE_RETENTION_SECS + 2, &view)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        register(&store, &view, cid(b"other"), &record("doc-other"), 1).await,
        Admission::Registered { retired: None },
        "the slot comes back with the evidence"
    );
}

/// Stamping a slot on slotless evidence can grow it; the stamp is held to the
/// byte budget like any other quarantine write, even when the budget is full.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.bytes")]
async fn slot_stamp_preserves_quarantine_byte_budget() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(inner.clone());
    let view = view();
    // Tickets count up, so after these the next root probes from a slot of at
    // least 24, whose encoding is longer than an absent slot's.
    for filler in 0..24u8 {
        assert_eq!(
            register(
                &store,
                &view,
                cid(&[b'f', filler]),
                &record("doc-filler"),
                64
            )
            .await,
            Admission::Registered { retired: None }
        );
    }
    let root = cid(b"slotless");
    let mut evidence = quarantined("doc", "terminal");
    evidence.quarantined_at_unix_secs = 2;
    store.quarantine(&root, &evidence, &view).await.unwrap();

    // An older record fills the budget to the exact byte.
    let other = cid(b"older evidence");
    let mut padding = quarantined("doc-other", &"x".repeat(MAX_QUARANTINED_BYTES / 2));
    padding.quarantined_at_unix_secs = 1;
    store.quarantine(&other, &padding, &view).await.unwrap();
    let short = MAX_QUARANTINED_BYTES - quarantine_bytes(&inner).await;
    padding.reason.push_str(&"x".repeat(short));
    store.quarantine(&other, &padding, &view).await.unwrap();
    assert_eq!(
        quarantine_bytes(&inner).await,
        MAX_QUARANTINED_BYTES,
        "the budget starts full"
    );

    assert_eq!(
        register(&store, &view, root, &record("doc"), 64).await,
        Admission::Registered { retired: None }
    );
    let stamped = store
        .load_quarantined()
        .await
        .unwrap()
        .into_iter()
        .find(|(kept, _)| *kept == root)
        .map(|(_, entry)| entry.slot);
    assert!(
        matches!(stamped, Some(Some(slot)) if (24..256).contains(&slot)),
        "the evidence carries a two-byte slot: {stamped:?}"
    );
    let total = quarantine_bytes(&inner).await;
    assert!(
        total <= MAX_QUARANTINED_BYTES,
        "keys plus values fit the budget: {total} bytes"
    );
}

/// A store from before quarantine records carried slots can hold a live record
/// with a slot beside slotless evidence for the same root. Removing the live
/// record passes its slot to the evidence, so admission stays blocked while
/// the evidence exists and succeeds once it expires.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
async fn legacy_slotless_evidence_keeps_live_slot_until_expiry() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let view = view();
    let root = cid(b"legacy");
    assert_eq!(
        register(&store, &view, root, &record("doc"), 1).await,
        Admission::Registered { retired: None }
    );
    // Slotless evidence beside it, written as the base format left it.
    let mut evidence = quarantined("doc", "terminal");
    evidence.quarantined_at_unix_secs = 1;
    write_raw_evidence(&inner, &root, &evidence).await;

    store.remove(&root, &view).await.unwrap();
    assert_eq!(
        register(&store, &view, cid(b"other"), &record("doc-other"), 1).await,
        Admission::AtCapacity,
        "the evidence holds the slot the live record named"
    );
    assert_eq!(
        store
            .expire_quarantined(QUARANTINE_RETENTION_SECS + 2, &view)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        register(&store, &view, cid(b"other"), &record("doc-other"), 1).await,
        Admission::Registered { retired: None },
        "the slot comes back with the evidence"
    );
}

/// A leftover, a live record an earlier build left beside its root's
/// quarantine record, is retired by the sweep that reads it: the sweep
/// neither returns it nor puts it in the view, and the evidence stays.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.recovery")]
async fn a_sweep_retires_legacy_leftovers() {
    let store = memory_store();
    let view = view();
    let root = cid(b"leftover");
    store
        .quarantine(&root, &quarantined("doc", "terminal"), &view)
        .await
        .unwrap();
    store.put(&root, &record("doc")).await.unwrap();
    let kept = cid(b"kept");
    store.put(&kept, &record("doc-kept")).await.unwrap();

    let swept = store.sweep(&view).await.unwrap();

    assert_eq!(
        sorted_roots(swept),
        vec![kept],
        "the sweep returns no leftover"
    );
    assert_eq!(sorted_roots(store.load_all().await.unwrap()), vec![kept]);
    assert!(!view.contains(&root), "nothing can acknowledge it");
    assert!(view.contains(&kept));
    assert!(
        store.is_quarantined(&root).await.unwrap(),
        "the evidence stays"
    );
}

/// Re-pushing a slotless leftover makes it a registration, which must hold
/// paid capacity: with the only slot taken, it is refused, and the leftover is
/// left as it was.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
async fn slotless_leftover_repush_requires_capacity() {
    let store = memory_store();
    let view = view();
    assert_eq!(
        register(&store, &view, cid(b"occupier"), &record("doc-occ"), 1).await,
        Admission::Registered { retired: None }
    );
    let root = cid(b"leftover");
    store
        .quarantine(&root, &quarantined("doc", "terminal"), &view)
        .await
        .unwrap();
    store.put(&root, &record("doc")).await.unwrap();

    assert_eq!(
        register(&store, &view, root, &record("doc"), 1).await,
        Admission::AtCapacity,
        "a re-push takes a slot like any registration"
    );
    assert!(
        store.restorable(&root).await.unwrap().is_none(),
        "the refused re-push left it a leftover"
    );
}

/// A slotless leftover's re-push is admitted by the same decision as a root
/// new to the store: linking the scope's current head, it takes over that
/// parent's slot and charge rather than being refused for want of a new one.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
async fn slotless_leftover_inherits_paid_parent() {
    let store = memory_store();
    let view = view();
    let parent = cid(b"parent");
    assert_eq!(
        register(&store, &view, parent, &head(1), 1).await,
        Admission::Registered { retired: None },
        "the parent holds the only slot"
    );
    let child = cid(b"child");
    store
        .quarantine(&child, &quarantined("doc", "terminal"), &view)
        .await
        .unwrap();
    store.put(&child, &head(2)).await.unwrap();

    assert_eq!(
        register_over(&store, &view, child, &[parent], &head(2), 1).await,
        Admission::Registered {
            retired: Some(parent)
        },
        "the re-push takes over its parent's capacity"
    );
    assert_eq!(sorted_roots(store.load_all().await.unwrap()), vec![child]);
    assert!(store.restorable(&child).await.unwrap().is_some());
    assert_eq!(
        register(&store, &view, cid(b"other"), &record("doc-other"), 1).await,
        Admission::AtCapacity,
        "the child holds the slot it inherited"
    );
}

/// A re-push admitted after its root was quarantined is acknowledged work:
/// when the old evidence expires, the live record stays, with its slot and
/// its charge.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.removal")]
async fn expiry_preserves_admitted_repush() {
    let store = memory_store();
    let view = view();
    let root = cid(b"repushed");
    assert_eq!(
        register(&store, &view, root, &record("doc"), 1).await,
        Admission::Registered { retired: None }
    );
    let mut evidence = quarantined("doc", "terminal");
    evidence.quarantined_at_unix_secs = 1;
    store.quarantine(&root, &evidence, &view).await.unwrap();
    assert_eq!(
        register(&store, &view, root, &record("doc"), 1).await,
        Admission::Registered { retired: None },
        "the re-push is admitted"
    );

    assert_eq!(
        store
            .expire_quarantined(QUARANTINE_RETENTION_SECS + 2, &view)
            .await
            .unwrap(),
        1
    );

    assert!(!store.is_quarantined(&root).await.unwrap());
    assert_eq!(
        sorted_roots(store.load_all().await.unwrap()),
        vec![root],
        "the re-push outlives the evidence"
    );
    let probe = cid(b"probe");
    let next = record("doc-probe");
    assert_eq!(
        register(&store, &view, probe, &next, 1).await,
        Admission::AtCapacity,
        "it keeps its slot"
    );
    assert_eq!(
        register_within(&store, &view, probe, &[], &next, 2, 1).await,
        Admission::AtPeerCapacity,
        "and its charge"
    );

    assert!(store.remove(&root, &view).await.unwrap());
    assert_eq!(
        register_within(&store, &view, probe, &[], &next, 1, 1).await,
        Admission::Registered { retired: None },
        "removing the last claim returns both"
    );
}

/// Commits a re-push and replacement quarantine before the first retention
/// deletion transaction, after retention has chosen the old value.
struct RefreshesBefore {
    inner: Arc<RegolithStore>,
    root: Cid,
    replacement: PersistedQuarantinedDag,
    view: Arc<PersistedView>,
    owed: std::sync::atomic::AtomicBool,
}

impl storage::corekv::private::Sealed for RefreshesBefore {}

#[async_trait]
impl Store for RefreshesBefore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(
        &self,
        key: &[u8],
        count: u64,
    ) -> storage::corekv::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    fn transaction_stats_handle(&self) -> Option<storage::backends::TransactionStatsHandle> {
        self.inner.transaction_stats_handle()
    }

    async fn new_txn(&self, readonly: bool) -> storage::corekv::Result<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: storage::corekv::RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, storage::corekv::RetryAttemptError> {
        if self.owed.swap(false, Ordering::SeqCst) {
            let beside = PendingDagStore::new(Arc::clone(&self.inner));
            assert_eq!(
                register(&beside, &self.view, self.root, &self.replacement.record, 4).await,
                Admission::Registered { retired: None },
                "the re-push is admitted"
            );
            beside
                .quarantine(&self.root, &self.replacement, &self.view)
                .await
                .unwrap();
        }
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}

/// The legacy snapshot exceeds the byte budget, so the lower key falls below
/// the survivor floor even though both rows are recent. A new rejection at
/// that key changes only the diagnostic, not the timestamp, size or slot.
/// Checking less than the full value would let the old plan delete it.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
async fn retention_keeps_same_second_refresh() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let view = view();
    let before = PendingDagStore::new(Arc::clone(&inner));
    let now = QUARANTINE_RETENTION_SECS + 100;
    let key = |root: &Cid| {
        storage::keys::systemstore::P2PQuarantinedDagKey::new(root.to_string()).bytes()
    };
    let (one, two) = (cid(b"refreshed"), cid(b"fresh"));
    let (a, b) = if key(&one) < key(&two) {
        (one, two)
    } else {
        (two, one)
    };
    let mut original = quarantined("doc-a", "terminal first");
    original.quarantined_at_unix_secs = now;
    assert_eq!(
        register(&before, &view, a, &original.record, 4).await,
        Admission::Registered { retired: None }
    );
    before.quarantine(&a, &original, &view).await.unwrap();
    let (_, mut replacement) = before.load_quarantined().await.unwrap().pop().unwrap();
    let slot = replacement.slot;
    let size = replacement.to_bytes().unwrap().len();
    replacement.reason = "terminal again".into();
    assert_eq!(replacement.to_bytes().unwrap().len(), size);

    // This newer row by key fits alone, but leaves no room for `a` in the
    // snapshot. The replacement write makes room for itself by evicting `b`.
    write_raw_evidence(
        &inner,
        &b,
        &evidence_of_size(&b, now, MAX_QUARANTINED_BYTES),
    )
    .await;
    let store = PendingDagStore::new(Arc::new(RefreshesBefore {
        inner,
        root: a,
        replacement,
        view: Arc::clone(&view),
        owed: std::sync::atomic::AtomicBool::new(true),
    }));

    assert_eq!(
        store.expire_quarantined(now, &view).await.unwrap(),
        0,
        "the refresh is not the record retention decided on"
    );
    let kept = store.load_quarantined().await.unwrap();
    let [(root, evidence)] = kept.as_slice() else {
        panic!("only the replacement should survive");
    };
    assert_eq!(*root, a);
    assert_eq!(
        (
            evidence.reason.as_str(),
            evidence.quarantined_at_unix_secs,
            evidence.slot,
        ),
        ("terminal again", now, slot),
        "the equal-size, same-second replacement stays"
    );
    assert_eq!(
        register_within(
            &store,
            &view,
            cid(b"probe"),
            &[],
            &record("doc-probe"),
            1000,
            1
        )
        .await,
        Admission::AtPeerCapacity,
        "and holds its charge"
    );
}

/// The stamp and slot of a stored record are read in place: a megabyte of
/// reason costs no allocation, and what a full decode refuses is refused.
#[test]
fn quarantine_meta_skips_large_reason_without_copying() {
    use super::meta::{quarantine_meta, QuarantineMeta};

    let mut entry = quarantined("doc", &"x".repeat(1 << 20));
    entry.quarantined_at_unix_secs = 42;
    entry.slot = Some(7);
    let bytes = entry.to_bytes().unwrap();

    let (meta, allocated) = crate::test_alloc::allocated_by(|| quarantine_meta(&bytes));
    assert_eq!(
        meta,
        Some(QuarantineMeta {
            quarantined_at_unix_secs: 42,
            slot: Some(7),
        })
    );
    assert_eq!(allocated, 0, "nothing is copied");

    entry.slot = None;
    let slotless = entry.to_bytes().unwrap();
    assert_eq!(quarantine_meta(&slotless).map(|meta| meta.slot), Some(None));
    assert_eq!(
        quarantine_meta(&bytes[..bytes.len() / 2]),
        None,
        "truncated"
    );
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert_eq!(quarantine_meta(&trailing), None, "trailing bytes");
    assert_eq!(quarantine_meta(&[0xff; 16]), None, "not a record");
}

/// A slot the evidence already holds is confirmed from its stamp and slot
/// alone: with a megabyte of reason, nothing is allocated and nothing is
/// rewritten. Evidence that needs the slot written is re-encoded with it.
#[test]
fn already_stamped_evidence_skips_large_reason() {
    use super::store::{stamp_decision, Stamp};

    let mut entry = quarantined("doc", &"x".repeat(1 << 20));
    entry.slot = Some(7);
    let stamped = entry.to_bytes().unwrap();

    let (decision, allocated) = crate::test_alloc::allocated_by(|| stamp_decision(&stamped, 7));
    assert_eq!(decision.unwrap(), Stamp::Held(true));
    assert_eq!(allocated, 0, "the held slot is read in place");
    assert_eq!(stamp_decision(&stamped, 8).unwrap(), Stamp::Held(false));

    entry.slot = None;
    let Stamp::Rewrite(rewritten) = stamp_decision(&entry.to_bytes().unwrap(), 7).unwrap() else {
        panic!("slotless evidence takes the slot");
    };
    assert_eq!(
        PersistedQuarantinedDag::from_bytes(&rewritten)
            .unwrap()
            .slot,
        Some(7)
    );
}

/// A re-push admitted beside evidence this build cannot read is a re-push:
/// when that evidence expires, the live record stays restorable and charged.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.removal")]
async fn repush_survives_unreadable_evidence_expiry() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let view = view();
    let root = cid(b"unreadable");
    let readable = quarantined("doc", "terminal").to_bytes().unwrap();
    let mut txn = Systemstore::new(Arc::clone(&inner))
        .new_txn(false)
        .await
        .unwrap();
    txn.set(
        &storage::keys::systemstore::P2PQuarantinedDagKey::new(root.to_string()).bytes(),
        &readable[..readable.len() / 2],
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    assert!(store.is_quarantined(&root).await.unwrap());

    assert_eq!(
        register(&store, &view, root, &record("doc"), 4).await,
        Admission::Registered { retired: None },
        "the re-push is admitted"
    );
    assert_eq!(
        store
            .expire_quarantined(QUARANTINE_RETENTION_SECS + 2, &view)
            .await
            .unwrap(),
        1,
        "unreadable evidence counts as expired"
    );

    assert!(!store.is_quarantined(&root).await.unwrap());
    assert!(
        store.restorable(&root).await.unwrap().is_some(),
        "the re-push outlives the evidence"
    );
    assert_eq!(
        register_within(
            &store,
            &view,
            cid(b"probe"),
            &[],
            &record("doc-probe"),
            1000,
            1
        )
        .await,
        Admission::AtPeerCapacity,
        "and keeps its charge"
    );
}

/// A re-push removed while evidence `value`, which cannot be read whole,
/// remains gives its slot and its charge back together: admitted again and
/// removed again, the root has cost its peer one admission at a time, so two
/// fresh roots of the peer fit a share of two.
async fn removal_before_unreadable_evidence_returns_share_once(value: &[u8]) {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let view = view();
    let root = cid(b"unreadable");
    let mut txn = Systemstore::new(Arc::clone(&inner))
        .new_txn(false)
        .await
        .unwrap();
    txn.set(
        &storage::keys::systemstore::P2PQuarantinedDagKey::new(root.to_string()).bytes(),
        value,
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    assert!(store.is_quarantined(&root).await.unwrap());

    for round in 0..2 {
        assert_eq!(
            register_within(&store, &view, root, &[], &record("doc"), 1000, 2).await,
            Admission::Registered { retired: None },
            "admission {round}"
        );
        assert!(store.remove(&root, &view).await.unwrap());
    }
    store.remove_quarantined(&root, &view).await.unwrap();

    for fresh in [&b"first"[..], b"second"] {
        assert_eq!(
            register_within(&store, &view, cid(fresh), &[], &record("doc"), 1000, 2).await,
            Admission::Registered { retired: None },
            "the peer's share is whole again"
        );
    }
}

/// Truncated evidence: not even its stamp can be read.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.removal")]
async fn removing_repush_before_unreadable_evidence_expiry_returns_share_once() {
    let readable = quarantined("doc", "terminal").to_bytes().unwrap();
    removal_before_unreadable_evidence_returns_share_once(&readable[..readable.len() / 2]).await;
}

/// Slotless evidence whose stamp reads but which lacks the record a full
/// decode requires, so no slot can be recorded on it.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.removal")]
async fn removing_repush_before_undecodable_slotless_evidence_returns_share_once() {
    #[derive(serde::Serialize)]
    struct NoRecord {
        reason: String,
        quarantined_at_unix_secs: u64,
        slot: Option<u64>,
    }
    let value = defra_core::cbor::to_vec(&NoRecord {
        reason: "terminal".to_string(),
        quarantined_at_unix_secs: PersistedQuarantinedDag::now_unix_secs(),
        slot: None,
    })
    .unwrap();
    assert!(super::meta::quarantine_meta(&value).is_some());
    assert!(PersistedQuarantinedDag::from_bytes(&value).is_err());
    removal_before_unreadable_evidence_returns_share_once(&value).await;
}

/// Evidence holding a slot and a charge its root paid for, which this build
/// can no longer read, still returns both, whichever goes first: its expiry,
/// or a re-push, which reuses them, and that re-push's removal. Under a cap
/// and a share of one, a fresh root fits afterwards.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.expiry")]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.removal")]
async fn unreadable_paid_evidence_returns_its_original_capacity() {
    for repush_first in [false, true] {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let store = PendingDagStore::new(Arc::clone(&inner));
        let view = view();
        let root = cid(b"paid");
        assert_eq!(
            register_within(&store, &view, root, &[], &record("doc"), 1, 1).await,
            Admission::Registered { retired: None }
        );
        store
            .quarantine(&root, &quarantined("doc", "terminal"), &view)
            .await
            .unwrap();
        let (_, paid) = store.load_quarantined().await.unwrap().pop().unwrap();
        assert!(paid.slot.is_some(), "the evidence holds the root's slot");
        let readable = paid.to_bytes().unwrap();
        let mut txn = Systemstore::new(Arc::clone(&inner))
            .new_txn(false)
            .await
            .unwrap();
        txn.set(
            &storage::keys::systemstore::P2PQuarantinedDagKey::new(root.to_string()).bytes(),
            &readable[..readable.len() / 2],
        )
        .await
        .unwrap();
        txn.commit().await.unwrap();

        if repush_first {
            assert_eq!(
                register_within(&store, &view, root, &[], &record("doc"), 1, 1).await,
                Admission::Registered { retired: None },
                "the re-push reuses what its root paid"
            );
            assert!(store.remove(&root, &view).await.unwrap());
        } else {
            assert_eq!(
                store
                    .expire_quarantined(QUARANTINE_RETENTION_SECS + 2, &view)
                    .await
                    .unwrap(),
                1
            );
        }
        assert!(!store.is_quarantined(&root).await.unwrap());
        assert_eq!(
            register_within(&store, &view, cid(b"fresh"), &[], &record("doc"), 1, 1).await,
            Admission::Registered { retired: None },
            "re-push first: {repush_first}; the slot and the charge came back"
        );
    }
}

/// A repeat rejection of a root whose paid evidence this build can no longer
/// read keeps that slot on the replacement, so removing the replacement
/// returns it: under a cap of one, a fresh root fits afterwards.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.admission")]
async fn repeat_quarantine_of_unreadable_paid_evidence_returns_capacity() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let view = view();
    let root = cid(b"paid");
    assert_eq!(
        register_within(&store, &view, root, &[], &record("doc"), 1, 1).await,
        Admission::Registered { retired: None }
    );
    store
        .quarantine(&root, &quarantined("doc", "terminal"), &view)
        .await
        .unwrap();
    let (_, paid) = store.load_quarantined().await.unwrap().pop().unwrap();
    let readable = paid.to_bytes().unwrap();
    let mut txn = Systemstore::new(Arc::clone(&inner))
        .new_txn(false)
        .await
        .unwrap();
    txn.set(
        &storage::keys::systemstore::P2PQuarantinedDagKey::new(root.to_string()).bytes(),
        &readable[..readable.len() / 2],
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();

    store
        .quarantine(&root, &quarantined("doc", "terminal again"), &view)
        .await
        .unwrap();
    let (_, replacement) = store.load_quarantined().await.unwrap().pop().unwrap();
    assert_eq!(
        replacement.slot, paid.slot,
        "the replacement keeps the paid slot"
    );
    store.remove_quarantined(&root, &view).await.unwrap();

    assert_eq!(
        register_within(&store, &view, cid(b"fresh"), &[], &record("doc"), 1, 1).await,
        Admission::Registered { retired: None },
        "the slot and the charge came back"
    );
}

/// A repeat quarantine keeps the slot its earlier record holds, whatever slot
/// the caller's entry carries: a stale copy must not move ownership.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.admission")]
async fn repeat_quarantine_preserves_durable_slot() {
    let store = memory_store();
    let view = view();
    let root = cid(b"repeated");
    assert_eq!(
        register(&store, &view, root, &record("doc"), 4).await,
        Admission::Registered { retired: None }
    );
    store
        .quarantine(&root, &quarantined("doc", "terminal"), &view)
        .await
        .unwrap();
    let slot_of = |records: Vec<(Cid, PersistedQuarantinedDag)>| {
        records
            .into_iter()
            .find(|(kept, _)| *kept == root)
            .and_then(|(_, entry)| entry.slot)
    };
    let held = slot_of(store.load_quarantined().await.unwrap());
    assert!(held.is_some(), "the evidence holds the live record's slot");

    let mut stale = quarantined("doc", "again");
    stale.slot = held.map(|slot| slot + 1);
    store.quarantine(&root, &stale, &view).await.unwrap();
    assert_eq!(
        slot_of(store.load_quarantined().await.unwrap()),
        held,
        "the stored slot is unchanged"
    );
}

/// A slot stamp on legacy evidence that cannot fit even alone drops that
/// evidence only: unrelated evidence, and the charge it holds, survive.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.oversized")]
async fn oversized_legacy_stamp_preserves_other_evidence() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let view = view();
    let other = cid(b"other evidence");
    assert_eq!(
        register(&store, &view, other, &record("doc-other"), 64).await,
        Admission::Registered { retired: None }
    );
    store
        .quarantine(&other, &quarantined("doc-other", "terminal"), &view)
        .await
        .unwrap();
    let root = cid(b"legacy");
    take_tickets_then_register(&store, &view, root, &record("doc")).await;
    // Legacy evidence that takes the whole budget alone: one more byte for its
    // slot cannot fit whatever is evicted.
    write_raw_evidence(
        &inner,
        &root,
        &evidence_of_size(&root, 2, MAX_QUARANTINED_BYTES),
    )
    .await;

    store.remove(&root, &view).await.unwrap();

    assert!(
        store.is_quarantined(&other).await.unwrap(),
        "unrelated evidence survives"
    );
    assert!(
        !store.is_quarantined(&root).await.unwrap(),
        "evidence that cannot carry its slot goes"
    );
    // The peer holds the fillers' charges and the other evidence's: a share of
    // exactly that many is full.
    assert_eq!(
        register_within(
            &store,
            &view,
            cid(b"probe"),
            &[],
            &record("doc-probe"),
            1000,
            TICKET_FILLERS + 1
        )
        .await,
        Admission::AtPeerCapacity,
        "the other evidence keeps its charge"
    );
    assert_eq!(
        register_within(
            &store,
            &view,
            cid(b"probe"),
            &[],
            &record("doc-probe"),
            TICKET_FILLERS + 2,
            TICKET_FILLERS + 2,
        )
        .await,
        Admission::Registered { retired: None },
        "the discarded evidence returned its slot and peer charge"
    );
}

/// A child that reuses its own evidence's slot and retires a legacy parent:
/// stamping the parent's slot on its evidence evicts the child's evidence, and
/// the live child must still hold its slot and its charge.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.eviction")]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.removal")]
async fn parent_stamp_eviction_preserves_child_capacity() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let view = view();
    let parent = cid(b"parent");
    take_tickets_then_register(&store, &view, parent, &head(1)).await;
    let child = cid(b"child");
    assert_eq!(
        register(&store, &view, child, &record("doc-child"), 64).await,
        Admission::Registered { retired: None }
    );
    let mut evidence = quarantined("doc-child", "terminal");
    evidence.quarantined_at_unix_secs = 1;
    store.quarantine(&child, &evidence, &view).await.unwrap();
    // The parent's legacy evidence fills the rest of the budget, so the byte
    // its slot adds must evict the older, child's, evidence.
    let child_bytes = quarantine_bytes(&inner).await;
    write_raw_evidence(
        &inner,
        &parent,
        &evidence_of_size(&parent, 2, MAX_QUARANTINED_BYTES - child_bytes),
    )
    .await;
    assert_eq!(quarantine_bytes(&inner).await, MAX_QUARANTINED_BYTES);

    assert_eq!(
        register_over(&store, &view, child, &[parent], &head(2), 64).await,
        Admission::Registered {
            retired: Some(parent)
        }
    );
    assert!(
        !store.is_quarantined(&child).await.unwrap(),
        "the parent's stamp evicted the child's evidence"
    );
    assert!(store.is_quarantined(&parent).await.unwrap());
    assert_eq!(
        sorted_roots(store.load_all().await.unwrap()).len(),
        TICKET_FILLERS + 1
    );

    // The peer holds the fillers', the child's and the parent evidence's
    // charges: a share of exactly that many is full.
    assert_eq!(
        register_within(
            &store,
            &view,
            cid(b"probe"),
            &[],
            &record("doc-probe"),
            1000,
            TICKET_FILLERS + 2
        )
        .await,
        Admission::AtPeerCapacity,
        "the live child keeps its charge"
    );
    assert_eq!(
        register_within(
            &store,
            &view,
            cid(b"probe"),
            &[],
            &record("doc-probe"),
            64,
            TICKET_FILLERS + 3,
        )
        .await,
        Admission::Registered { retired: None },
        "the evicted evidence did not leave an extra charge"
    );
    // Include the successful probe when counting the free slots.
    let mut admitted = 1;
    for probe in 0..64u8 {
        match register(&store, &view, cid(&[b'p', probe]), &record("doc-probe"), 64).await {
            Admission::Registered { .. } => admitted += 1,
            Admission::AtCapacity => break,
            other => panic!("unexpected admission {other:?}"),
        }
    }
    assert_eq!(
        admitted,
        64 - (TICKET_FILLERS + 2),
        "the live child keeps its slot"
    );
}

/// A parent with no slot pays for nothing: its child must take real admission,
/// and is refused when the only slot is taken.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
async fn a_slotless_parent_cannot_pay_for_its_child() {
    let store = memory_store();
    let view = view();
    // The only slot is taken by an unrelated root.
    let occupier = cid(b"occupier");
    assert_eq!(
        register(&store, &view, occupier, &record("doc-occ"), 1).await,
        Admission::Registered { retired: None }
    );
    // A slotless parent, registered as gossip deferral does: no capacity, so
    // no slot and no share, but it is its scope's durable current head.
    let parent = cid(b"slotless-parent");
    assert_eq!(
        store
            .register(
                Registration {
                    root: parent,
                    parents: &[],
                    record: &head(1),
                    capacity: None,
                    peer_capacity: 0,
                },
                &view,
            )
            .await
            .unwrap(),
        Admission::Registered { retired: None }
    );

    // The child has no evidence of its own, so the only way it could be
    // admitted while every slot is taken is by inheriting its parent's.
    let child = cid(b"child");
    let outcome = register_over(&store, &view, child, &[parent], &head(2), 1).await;
    assert_eq!(
        outcome,
        Admission::AtCapacity,
        "a slotless parent cannot pay for its child"
    );
    assert!(
        store
            .load_all()
            .await
            .unwrap()
            .iter()
            .any(|(r, _)| *r == parent),
        "the parent is not retired by a refusal"
    );
    assert!(view.contains(&parent), "nor dropped from the view");
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.admission")]
async fn an_unpaid_parent_requires_fresh_capacity_for_its_child() {
    for repush in [false, true] {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let store = PendingDagStore::new(Arc::clone(&inner));
        let view = view();
        let parent = cid(b"pre-shares parent");
        let child = cid(b"child");
        let registered = Admission::Registered { retired: None };
        assert_eq!(
            register(&store, &view, parent, &head(1), 1).await,
            registered
        );

        // A store from before peer shares has the slot and scope head but
        // neither a payer nor an outstanding charge in the peer's count.
        let mut txn = Systemstore::new(inner).new_txn(false).await.unwrap();
        txn.delete(format!("/p2p/pending_dag_charge/{parent}").as_bytes())
            .await
            .unwrap();
        txn.delete(b"/p2p/pending_dag_peer/peer-1").await.unwrap();
        txn.commit().await.unwrap();
        store.sweep(&view).await.unwrap();
        if repush {
            store
                .quarantine(&child, &quarantined("doc", "terminal"), &view)
                .await
                .unwrap();
        }

        assert_eq!(
            register_within(&store, &view, child, &[parent], &head(2), 1, 1).await,
            Admission::AtCapacity
        );
        assert_eq!(store.load_all().await.unwrap(), vec![(parent, head(1))]);
        assert!(view.contains(&parent) && !view.contains(&child));

        let busy = cid(b"busy");
        let other = record("other");
        assert_eq!(register(&store, &view, busy, &other, 2).await, registered);
        assert_eq!(
            register_within(&store, &view, child, &[parent], &head(2), 3, 1).await,
            Admission::AtPeerCapacity
        );
        assert!(store.remove(&busy, &view).await.unwrap());
        assert_eq!(
            register_within(&store, &view, child, &[parent], &head(2), 2, 1).await,
            Admission::Registered {
                retired: Some(parent)
            }
        );
        assert_eq!(store.load_all().await.unwrap(), vec![(child, head(2))]);
        assert!(!view.contains(&parent) && view.contains(&child));
        assert_eq!(view.source_count(Some("peer-1")), 1);
        assert_eq!(
            register_within(&store, &view, busy, &[], &other, 2, 1).await,
            Admission::AtPeerCapacity,
            "the child holds a fresh charge"
        );
        assert_eq!(
            register(&store, &view, busy, &other, 2).await,
            registered,
            "retirement returned the parent's slot"
        );
    }
}

/// A child that supersedes a parent whose capacity still backs evidence takes
/// its own capacity, and the parent's live row still goes: from the store and
/// from the view alike, while its evidence stays.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.removal")]
async fn a_noninheriting_supersession_retires_the_parent_row() {
    let store = memory_store();
    let view = view();
    let parent = cid(b"evidenced-parent");
    assert_eq!(
        register(&store, &view, parent, &head(1), 2).await,
        Admission::Registered { retired: None }
    );
    store
        .quarantine(&parent, &quarantined("doc", "terminal"), &view)
        .await
        .unwrap();
    // Re-pushed, it reuses the slot its evidence holds: now it has both a live
    // row and evidence.
    assert_eq!(
        register(&store, &view, parent, &head(1), 2).await,
        Admission::Registered { retired: None }
    );

    let child = cid(b"superseding-child");
    assert_eq!(
        register_over(&store, &view, child, &[parent], &head(2), 2).await,
        Admission::Registered {
            retired: Some(parent)
        }
    );
    assert_eq!(
        sorted_roots(store.load_all().await.unwrap()),
        vec![child],
        "the parent's live row is gone from the store"
    );
    assert!(!view.contains(&parent) && view.contains(&child));
    assert!(
        store.is_quarantined(&parent).await.unwrap(),
        "its evidence stays"
    );
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.repush.ownership")]
async fn a_bad_charge_does_not_hide_other_payers_during_a_sweep() {
    let inner = Arc::new(RegolithStore::in_memory().unwrap());
    let store = PendingDagStore::new(Arc::clone(&inner));
    let live = view();
    let bad = cid(b"bad");
    let good = cid(b"good");
    for root in [bad, good] {
        assert_eq!(
            register(&store, &live, root, &record(&root.to_string()), 2).await,
            Admission::Registered { retired: None }
        );
    }
    let systemstore = Systemstore::new(inner);
    let mut txn = systemstore.new_txn(false).await.unwrap();
    let key = format!("/p2p/pending_dag_charge/{bad}");
    txn.set(key.as_bytes(), b"invalid").await.unwrap();
    txn.commit().await.unwrap();

    let rebuilt = view();
    store.sweep(&rebuilt).await.unwrap();
    assert!(rebuilt.contains(&bad) && rebuilt.contains(&good));
    assert_eq!(rebuilt.source_count(Some("peer-1")), 1);
    assert_eq!(rebuilt.source_count(None), 0);
}

/// A sweep rebuilds the view from the records it read: a record the view
/// never saw appears, and a root the view kept without a record goes.
#[nuclei::test]
async fn a_sweep_makes_the_view_the_records() {
    let store = memory_store();
    let view = view();
    let (kept, orphan) = (cid(b"kept"), cid(b"orphan"));
    assert_eq!(
        register(&store, &view, kept, &record("doc-kept"), 4).await,
        Admission::Registered { retired: None }
    );
    store.put(&orphan, &record("doc-orphan")).await.unwrap();
    assert!(store
        .remove(&kept, &Arc::new(PersistedView::default()))
        .await
        .unwrap());
    assert!(view.contains(&kept) && !view.contains(&orphan));

    let records = store.sweep(&view).await.unwrap();

    assert_eq!(records, vec![(orphan, record("doc-orphan"))]);
    assert!(view.contains(&orphan) && !view.contains(&kept));
    assert_eq!(view.len(), 1);
}

#[nuclei::test]
async fn put_load_remove_roundtrip() {
    let store = memory_store();
    let view = view();
    let root_a = cid(b"a");
    let root_b = cid(b"b");

    store.put(&root_a, &record("doc-a")).await.unwrap();
    store.put(&root_b, &record("doc-b")).await.unwrap();

    let mut loaded = store.load_all().await.unwrap();
    loaded.sort_by(|(_, x), (_, y)| x.doc_id.cmp(&y.doc_id));
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0].1, record("doc-a"));
    assert_eq!(loaded[0].0, root_a);

    assert!(store.remove(&root_a, &view).await.unwrap());
    let remaining = store.load_all().await.unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0, root_b);

    // Removing an absent record is a no-op, not an error.
    assert!(!store.remove(&root_a, &view).await.unwrap());
}

#[nuclei::test]
async fn put_overwrites_existing_record() {
    let store = memory_store();
    let root = cid(b"a");
    store.put(&root, &record("doc-old")).await.unwrap();
    store.put(&root, &record("doc-new")).await.unwrap();

    let loaded = store.load_all().await.unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].1.doc_id, "doc-new");
}

fn quarantined(doc: &str, reason: &str) -> PersistedQuarantinedDag {
    PersistedQuarantinedDag {
        slot: None,
        record: record(doc),
        reason: reason.to_string(),
        quarantined_at_unix_secs: 1_700_000_000,
    }
}

/// Live roots registered first, so the slot tickets count past 24: the next
/// root's slot encodes in two bytes, one more than an absent slot.
const TICKET_FILLERS: usize = 24;

/// Registers `root` after [`TICKET_FILLERS`] live roots of the same peer.
async fn take_tickets_then_register(
    store: &PendingDagStore,
    view: &Arc<PersistedView>,
    root: Cid,
    record: &PersistedPendingDag,
) {
    for filler in 0..TICKET_FILLERS as u8 {
        assert_eq!(
            register(
                store,
                view,
                cid(&[b'f', filler]),
                &self::record("doc-filler"),
                64
            )
            .await,
            Admission::Registered { retired: None }
        );
    }
    assert_eq!(
        register(store, view, root, record, 64).await,
        Admission::Registered { retired: None }
    );
}

/// Writes `entry` as `root`'s quarantine record directly, as an older build
/// left it, bypassing every rule the store now applies.
async fn write_raw_evidence(
    inner: &Arc<RegolithStore>,
    root: &Cid,
    entry: &PersistedQuarantinedDag,
) {
    let mut txn = Systemstore::new(Arc::clone(inner))
        .new_txn(false)
        .await
        .unwrap();
    txn.set(
        &storage::keys::systemstore::P2PQuarantinedDagKey::new(root.to_string()).bytes(),
        &entry.to_bytes().unwrap(),
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
}

/// Slotless evidence for `root`, stamped at `stamp`, padded so its key and
/// value take exactly `bytes` of the quarantine budget.
fn evidence_of_size(root: &Cid, stamp: u64, bytes: usize) -> PersistedQuarantinedDag {
    let key = "/p2p/quarantined_dag/".len() + root.to_string().len();
    // Half the target keeps the reason's length header one size throughout.
    let mut entry = quarantined("doc", &"x".repeat(bytes / 2));
    entry.quarantined_at_unix_secs = stamp;
    let short = bytes - key - entry.to_bytes().unwrap().len();
    entry.reason.push_str(&"x".repeat(short));
    assert_eq!(key + entry.to_bytes().unwrap().len(), bytes);
    entry
}

/// Keys plus values of every quarantine record, as the store's budget counts them.
async fn quarantine_bytes(inner: &Arc<RegolithStore>) -> usize {
    let txn = Systemstore::new(inner.clone()).new_txn(true).await.unwrap();
    let mut rows = txn
        .iterator(
            storage::corekv::IterOptions::new()
                .with_prefix(P2PQuarantinedDagKey::p2p_quarantined_dag_prefix()),
        )
        .await
        .unwrap();
    let mut bytes = 0;
    while let Some(pair) = rows.next().await.unwrap() {
        bytes += pair.key.len() + pair.value.len();
    }
    rows.close().await.unwrap();
    txn.discard();
    bytes
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.bounds.bytes")]
async fn incoming_key_counts_toward_the_write_budget() {
    let old = cid(b"older");
    let new = cid(b"incoming");
    let key_bytes = P2PQuarantinedDagKey::new(new.to_string()).bytes().len();
    for extra in [0, key_bytes] {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let store = PendingDagStore::new(inner.clone());
        let view = view();
        let older = evidence_of_size(&old, 1, MAX_QUARANTINED_BYTES / 2);
        let mut incoming = quarantined("new", &"x".repeat(1 << 16));
        incoming.quarantined_at_unix_secs = 2;
        // Measure the actual storage envelope with the same CBOR length width.
        store.quarantine(&new, &incoming, &view).await.unwrap();
        let overhead = quarantine_bytes(&inner).await - incoming.reason.len();
        incoming.reason = "x".repeat(MAX_QUARANTINED_BYTES / 2 - overhead + extra);
        store.remove_quarantined(&new, &view).await.unwrap();
        write_raw_evidence(&inner, &old, &older).await;
        store.quarantine(&new, &incoming, &view).await.unwrap();
        assert!(store.is_quarantined(&new).await.unwrap());
        assert_eq!(store.is_quarantined(&old).await.unwrap(), extra == 0);
        let expected = if extra == 0 {
            MAX_QUARANTINED_BYTES
        } else {
            MAX_QUARANTINED_BYTES / 2 + key_bytes
        };
        assert_eq!(quarantine_bytes(&inner).await, expected);
    }
}

#[nuclei::test]
async fn quarantine_load_remove_roundtrip() {
    let store = memory_store();
    let root = cid(b"a");

    assert!(!store.is_quarantined(&root).await.unwrap());

    let entry = quarantined("doc-a", "unique constraint violation");
    store.quarantine(&root, &entry, &view()).await.unwrap();

    assert!(store.is_quarantined(&root).await.unwrap());

    let loaded = store.load_quarantined().await.unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].0, root);
    assert_eq!(loaded[0].1, entry);

    let removing_view = view();
    store
        .remove_quarantined(&root, &removing_view)
        .await
        .unwrap();
    assert!(!store.is_quarantined(&root).await.unwrap());
    assert!(store.load_quarantined().await.unwrap().is_empty());

    // Removing an absent record is a no-op, not an error.
    store
        .remove_quarantined(&root, &removing_view)
        .await
        .unwrap();
}

/// The quarantine keyspace is deliberately outside `/p2p/pending_dag/`:
/// the live resync sweep's prefix scan must never observe a quarantined root,
/// or it would re-drive a merge known to fail every time.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.sync.quarantine.status")]
async fn quarantined_root_is_absent_from_live_load_all() {
    let store = memory_store();
    let live_root = cid(b"live");
    let quarantined_root = cid(b"quarantined");

    store.put(&live_root, &record("doc-live")).await.unwrap();
    store
        .quarantine(
            &quarantined_root,
            &quarantined("doc-quarantined", "unique constraint violation"),
            &view(),
        )
        .await
        .unwrap();

    let live = store.load_all().await.unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].0, live_root);

    let quarantined_records = store.load_quarantined().await.unwrap();
    assert_eq!(quarantined_records.len(), 1);
    assert_eq!(quarantined_records[0].0, quarantined_root);
}

mod gossip;
