//! Owed changes sent through a provider that journals its requests: each
//! change is marked in flight before its request goes, a change found
//! marked after a crash is decided by the journal, a receipt or the note and
//! sent again only when none knows it, the changes one transaction staged
//! one after the other share a request, and a refused request is sent again
//! one change at a time (`proofs/tla/AcpOutbox.tla`, `Journaled = TRUE`).
//!
//! A crash is a new gate over the same store and the same provider: what
//! the drainer held in memory is gone, and what the store and the provider's
//! worker keep stays.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use acp::{
    drain_owed_changes_with_backoff, DocumentACP, InFlight, OwedChange, OwedCount, OwedJournal,
    OwedOp, OwedScope, OwedSettlement, OwedState, PreparedRequest, RequestOutcome, Submission,
    MAX_FAILED_SUBMISSIONS,
};
use identity::Did;
use regolith::sync::{HopscotchMap, SegQueue};
use storage::RegolithStore;

use super::external_outbox::Gate;
use super::external_registration::{
    alice, bob, gate, mallory, RemoteAcp, MANAGER, POLICY, RESOURCE,
};
use super::external_staging::{carol, Change, Staging};

type Map<K, V> = HopscotchMap<K, V, rapidhash::fast::RandomState>;

fn map<K, V>() -> Map<K, V>
where
    K: std::hash::Hash + Eq + Clone + 'static,
    V: Clone + 'static,
{
    HopscotchMap::with_hasher(rapidhash::fast::RandomState::default())
}

/// The request the worker's journal holds.
#[derive(Clone)]
struct Pending {
    digest: String,
    tx: String,
    changes: Vec<OwedChange>,
    /// What it came to, once it executed.
    landed: Option<bool>,
}

/// A provider's worker: one request journaled at a time, executed once,
/// its receipt kept by hash, and the outcome of a request resolved by anyone
/// but its own caller noted by digest.
struct Journal {
    remote: Weak<RemoteAcp>,
    prepared: Map<String, Vec<OwedChange>>,
    pending: Map<(), Pending>,
    receipts: Map<String, bool>,
    note: Map<String, bool>,
    /// How many changes each journaled request carried, in order.
    requests: SegQueue<usize>,
    next_tx: AtomicU64,
    /// The next journaling keeps the request and then the node crashes:
    /// the request's hash is never stored with its changes.
    crash_after_journal: AtomicBool,
    /// The next resolution executes the request and keeps its receipt, and
    /// then the node crashes before it stores what the request came to.
    crash_after_receipt: AtomicBool,
    /// The next resolution finds the request gone from the journal with no
    /// receipt or note of it: resolved by another, and since forgotten.
    forget_next: AtomicBool,
    /// The worker cannot build a request for the changes it is given.
    unsupported: AtomicBool,
}

impl Journal {
    fn on(remote: &Arc<RemoteAcp>) -> Arc<Self> {
        let journal = Arc::new(Self {
            remote: Arc::downgrade(remote),
            prepared: map(),
            pending: map(),
            receipts: map(),
            note: map(),
            requests: SegQueue::new(),
            next_tx: AtomicU64::new(1),
            crash_after_journal: AtomicBool::new(false),
            crash_after_receipt: AtomicBool::new(false),
            forget_next: AtomicBool::new(false),
            unsupported: AtomicBool::new(false),
        });
        let as_journal: Arc<dyn OwedJournal> = journal.clone();
        assert!(remote.journal.set(as_journal).is_ok());
        journal
    }

    fn remote(&self) -> Arc<RemoteAcp> {
        self.remote.upgrade().expect("the provider")
    }

    fn down(&self) -> bool {
        self.remote().down.load(Ordering::SeqCst)
    }

    /// The sizes of the requests journaled so far, taken out.
    fn take_requests(&self) -> Vec<usize> {
        std::iter::from_fn(|| self.requests.pop()).collect()
    }

    /// Execute `pending` once, all of its changes or none.
    async fn land(&self, pending: &mut Pending) -> bool {
        if let Some(applied) = pending.landed {
            return applied;
        }
        let remote = self.remote();
        let strict = remote.strict.load(Ordering::SeqCst);
        let applied = pending
            .changes
            .iter()
            .all(|change| !strict || remote.manages(&change.actor, &change.tuple.object));
        if applied {
            for change in &pending.changes {
                let answer = acp::outbox::submit_relationship(&*remote, change).await;
                assert_eq!(answer, Submission::Applied);
            }
        }
        pending.landed = Some(applied);
        applied
    }

    /// Resolve the journaled request: execute it, keep its receipt, note it
    /// when `note`, and let the journal go. What the provider does at start.
    async fn resolve(&self, note: bool) -> Option<(String, bool)> {
        let mut pending = self.pending.get(&())?;
        let applied = self.land(&mut pending).await;
        self.receipts.insert(pending.tx.clone(), applied);
        if note {
            self.note.insert(pending.digest.clone(), applied);
        }
        self.pending.remove(&());
        Some((pending.tx, applied))
    }
}

fn outcome(applied: bool, tx: &str) -> RequestOutcome {
    if applied {
        RequestOutcome::Applied
    } else {
        RequestOutcome::Rejected {
            reason: format!("submission {tx} was rejected"),
        }
    }
}

fn crashed() -> RequestOutcome {
    RequestOutcome::Unavailable {
        reason: "the node crashed".into(),
    }
}

#[async_trait::async_trait]
impl OwedJournal for Journal {
    async fn prepare(&self, changes: &[OwedChange]) -> acp::Result<PreparedRequest> {
        if self.unsupported.load(Ordering::SeqCst) {
            return Err(acp::Error::OwedSubmission(Submission::Unsupported {
                reason: "the provider cannot take this change".into(),
            }));
        }
        let seqs: Vec<String> = changes
            .iter()
            .map(|change| change.seq.to_string())
            .collect();
        let digest = format!("0xd{}", seqs.join("-"));
        self.prepared.insert(digest.clone(), changes.to_vec());
        Ok(PreparedRequest {
            digest: digest.clone(),
            bytes: digest.into_bytes(),
            carries: changes.len(),
            floor: None,
        })
    }

    async fn journal(&self, request: &PreparedRequest) -> acp::Result<String> {
        if self.down() {
            return Err(acp::Error::OwedSubmission(Submission::Unavailable {
                reason: "provider unreachable".into(),
            }));
        }
        if let Some(pending) = self.pending.get(&()) {
            if pending.digest == request.digest {
                return Ok(pending.tx);
            }
            self.resolve(true).await;
        }
        let tx = format!("0xt{}", self.next_tx.fetch_add(1, Ordering::SeqCst));
        let changes = self
            .prepared
            .get(&request.digest)
            .expect("a prepared request");
        self.requests.push(changes.len());
        self.pending.insert(
            (),
            Pending {
                digest: request.digest.clone(),
                tx: tx.clone(),
                changes,
                landed: None,
            },
        );
        if self.crash_after_journal.swap(false, Ordering::SeqCst) {
            return Err(acp::Error::OwedSubmission(Submission::Unavailable {
                reason: "the node crashed".into(),
            }));
        }
        Ok(tx)
    }

    async fn outcome(&self, flight: &InFlight) -> RequestOutcome {
        if self.down() {
            return RequestOutcome::Unavailable {
                reason: "provider unreachable".into(),
            };
        }
        if self.forget_next.swap(false, Ordering::SeqCst) {
            self.pending.remove(&());
            return RequestOutcome::Unknown;
        }
        if let Some(pending) = self.pending.get(&()) {
            if flight.tx.as_deref() == Some(pending.tx.as_str()) || flight.digest == pending.digest
            {
                let (tx, applied) = self
                    .resolve(flight.tx.is_none())
                    .await
                    .expect("the journaled request");
                if self.crash_after_receipt.swap(false, Ordering::SeqCst) {
                    return crashed();
                }
                return outcome(applied, &tx);
            }
        }
        if let Some(tx) = &flight.tx {
            if let Some(applied) = self.receipts.get(tx) {
                return outcome(applied, tx);
            }
        }
        match self.note.get(&flight.digest) {
            Some(applied) => outcome(applied, &flight.digest),
            None => RequestOutcome::Unknown,
        }
    }

    fn refusal(&self, _change: &OwedChange, reason: String) -> Submission {
        Submission::Refused { reason }
    }
}

/// Every refusal the gate told of: the change's sequence, and whether it
/// stays parked.
#[derive(Default)]
struct Refusals(SegQueue<(u64, bool)>);

impl acp::OwedRefusalListener for Refusals {
    fn refused(&self, change: &OwedChange, _reason: &str, kept: bool) {
        self.0.push((change.seq, kept));
    }
}

/// The transaction the records of a test's changes name as staging them.
const STAGED_BY: u64 = 41;

fn add(actor: Did, doc: &str, subject: Did) -> Change {
    Change::new(actor, doc, OwedOp::Add, subject)
}

/// A node on a provider that journals its requests.
async fn journaled() -> (Staging, Arc<Journal>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let remote = RemoteAcp::new();
    let journal = Journal::on(&remote);
    (Staging::on(store, remote, true).await, journal)
}

impl Staging {
    /// The gate a node that restarts after a crash opens on the same store
    /// and provider.
    fn restarted(&self) -> Gate {
        gate(&self.remote, self.store.clone())
    }
}

async fn pass(gate: &Gate) -> OwedSettlement {
    gate.settle_owed_changes_once(OwedScope::All).await.unwrap()
}

fn settled(count: u64) -> OwedSettlement {
    OwedSettlement {
        settled: count,
        ..OwedSettlement::default()
    }
}

fn unavailable() -> OwedSettlement {
    OwedSettlement {
        provider_unavailable: true,
        ..OwedSettlement::default()
    }
}

#[test]
fn a_change_committed_before_a_crash_is_sent_once_after_the_restart() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let doc = staging.create(alice(), "shared", None).await;
        staging.commit_change(add(alice(), &doc, bob())).await;
        assert!(staging.remote.take_writes().is_empty());

        let restarted = staging.restarted();
        assert_eq!(pass(&restarted).await, settled(1));
        assert_eq!(
            staging.remote.take_writes(),
            [(true, doc.clone(), bob().to_string())]
        );
        assert_eq!(journal.take_requests(), [1]);
        assert!(staging.queue().await.is_empty());
        assert_eq!(pass(&restarted).await, OwedSettlement::default());
        assert!(staging.remote.take_writes().is_empty());
    })
    .unwrap()
}

/// The request is journaled and the node crashes before the request's hash
/// is stored: the change names it by digest alone. The provider resolves the
/// journaled request at start and notes its outcome; the restarted drainer
/// finds the note by the digest and does not send the change again.
#[test]
fn a_change_marked_before_a_crash_is_decided_by_the_note_and_not_sent_again() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let doc = staging.create(alice(), "shared", None).await;
        let staged = staging.commit_change(add(alice(), &doc, bob())).await;

        journal.crash_after_journal.store(true, Ordering::SeqCst);
        assert_eq!(staging.pass_once().await, unavailable());
        let marked = staging.queue().await.remove(0);
        assert_eq!(marked.seq, staged.seq);
        let flight = marked.in_flight.expect("marked before it was journaled");
        assert_eq!(flight.tx, None, "the crash came before the hash was stored");
        assert!(staging.remote.take_writes().is_empty());

        // The provider at start: the journaled request executes, its outcome
        // is noted, and the journal lets it go.
        assert!(journal.resolve(true).await.is_some());
        assert_eq!(
            staging.remote.take_writes(),
            [(true, doc.clone(), bob().to_string())]
        );

        let restarted = staging.restarted();
        assert_eq!(pass(&restarted).await, settled(1));
        assert!(staging.remote.take_writes().is_empty(), "sent once");
        assert_eq!(journal.take_requests(), [1]);
        assert!(staging.queue().await.is_empty());
    })
    .unwrap()
}

/// As above, with the journaled request still there when the drainer
/// restarts: it takes the request up by its digest and resolves it itself.
#[test]
fn a_change_marked_before_a_crash_is_decided_by_the_journal_and_not_sent_again() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let doc = staging.create(alice(), "shared", None).await;
        staging.commit_change(add(alice(), &doc, bob())).await;

        journal.crash_after_journal.store(true, Ordering::SeqCst);
        assert_eq!(staging.pass_once().await, unavailable());

        let restarted = staging.restarted();
        assert_eq!(pass(&restarted).await, settled(1));
        assert_eq!(
            staging.remote.take_writes(),
            [(true, doc.clone(), bob().to_string())]
        );
        assert_eq!(journal.take_requests(), [1], "nothing journaled again");
        assert!(staging.queue().await.is_empty());
    })
    .unwrap()
}

/// The request executes and its receipt is kept, and the node crashes
/// before it stores what the request came to: the restarted drainer finds
/// the receipt by the stored hash.
#[test]
fn a_change_whose_receipt_was_kept_before_a_crash_is_settled_by_its_hash() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let doc = staging.create(alice(), "shared", None).await;
        staging.commit_change(add(alice(), &doc, bob())).await;

        journal.crash_after_receipt.store(true, Ordering::SeqCst);
        assert_eq!(staging.pass_once().await, unavailable());
        assert_eq!(
            staging.remote.take_writes(),
            [(true, doc.clone(), bob().to_string())]
        );
        let flight = staging.queue().await.remove(0).in_flight.unwrap();
        assert!(flight.tx.is_some(), "the hash was stored before the send");

        let restarted = staging.restarted();
        assert_eq!(pass(&restarted).await, settled(1));
        assert!(staging.remote.take_writes().is_empty(), "sent once");
        assert!(staging.queue().await.is_empty());
        assert!(staging.allowed(&bob(), &doc).await);
    })
    .unwrap()
}

/// While the provider is away the change stays marked and nothing is
/// journaled; once it is back the drainer finds no trace of the request and
/// sends the change, once.
#[test]
fn an_unavailable_provider_leaves_the_change_marked_until_it_comes_back() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let doc = staging.create(alice(), "shared", None).await;
        staging.commit_change(add(alice(), &doc, bob())).await;

        staging.remote.down.store(true, Ordering::SeqCst);
        assert_eq!(staging.pass_once().await, unavailable());
        assert_eq!(staging.pass_once().await, unavailable());
        assert!(staging.queue().await[0].in_flight.is_some());
        assert!(journal.take_requests().is_empty());

        staging.remote.down.store(false, Ordering::SeqCst);
        assert_eq!(staging.pass_once().await, settled(1));
        assert_eq!(
            staging.remote.take_writes(),
            [(true, doc.clone(), bob().to_string())]
        );
        assert_eq!(journal.take_requests(), [1]);
        assert!(staging.queue().await.is_empty());
    })
    .unwrap()
}

/// A checked change the provider refuses is parked and told of; a later
/// change of its tuple waits behind it, and the changes of other tuples go.
#[test]
fn a_refused_change_is_parked_and_told_of_and_holds_back_no_other_tuple() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let refusals = Arc::new(Refusals::default());
        staging.gate.watch_owed_refusals(refusals.clone());
        let doc = staging.create(alice(), "shared", None).await;
        let mut manager = add(alice(), &doc, mallory());
        manager.relation = MANAGER;
        staging.on_provider(alice(), manager.clone()).await;

        // Mallory manages when the change is staged, and no longer when it
        // is sent.
        let refused = staging.commit_change(add(mallory(), &doc, bob())).await;
        assert!(refused.authority_checked);
        manager.op = OwedOp::Delete;
        staging.on_provider(alice(), manager).await;
        let held = staging
            .commit_change(Change::new(alice(), &doc, OwedOp::Delete, bob()))
            .await;
        staging.commit_change(add(alice(), &doc, carol())).await;
        staging.remote.take_writes();

        assert_eq!(
            staging.pass_once().await,
            OwedSettlement {
                settled: 1,
                refused: 1,
                left: 1,
                ..OwedSettlement::default()
            }
        );
        assert_eq!(
            staging.remote.take_writes(),
            [(true, doc.clone(), carol().to_string())]
        );
        assert_eq!(journal.take_requests(), [1, 1]);
        assert_eq!(refusals.0.pop(), Some((refused.seq, true)));
        assert_eq!(refusals.0.pop(), None);
        let queue = staging.queue().await;
        assert!(matches!(queue[0].state, OwedState::Refused { .. }));
        assert_eq!(queue[0].in_flight, None);
        assert_eq!(queue[1].seq, held.seq);
        assert_eq!(queue[1].state, OwedState::Staged);
    })
    .unwrap()
}

/// The changes one transaction staged one after the other go in one
/// request, which the provider applies whole.
#[test]
fn the_changes_one_transaction_staged_go_in_one_request() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let doc = staging.create(alice(), "shared", None).await;
        let handle = staging.begin().await;
        let mut first = add(alice(), &doc, bob());
        first.txn = Some(STAGED_BY);
        let mut second = add(alice(), &doc, carol());
        second.txn = Some(STAGED_BY);
        let mut revoked = Change::new(alice(), &doc, OwedOp::Delete, bob());
        revoked.txn = Some(STAGED_BY);
        for change in [first, second, revoked] {
            staging.stage(&handle, change).await.unwrap();
        }
        staging.commit(&handle).await;

        assert_eq!(staging.pass_once().await, settled(3));
        assert_eq!(journal.take_requests(), [3]);
        assert_eq!(
            staging.remote.take_writes(),
            [
                (true, doc.clone(), bob().to_string()),
                (true, doc.clone(), carol().to_string()),
                (false, doc.clone(), bob().to_string()),
            ]
        );
        assert!(!staging.remote.holds(&doc, &bob()));
        assert!(staging.queue().await.is_empty());
    })
    .unwrap()
}

/// One request carries at most `MAX_CHANGES_PER_REQUEST` changes; the rest
/// of the transaction's go in the next.
#[test]
fn a_transaction_with_more_changes_than_a_request_carries_goes_in_two() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let doc = staging.create(alice(), "shared", None).await;
        let handle = staging.begin().await;
        let count = acp::MAX_CHANGES_PER_REQUEST + 1;
        for index in 0..count {
            let letter = char::from(b'a' + index as u8);
            let subject = Did::new(format!("did:key:z6Mkbatch{letter}")).unwrap();
            let mut change = add(alice(), &doc, subject);
            change.txn = Some(STAGED_BY);
            staging.stage(&handle, change).await.unwrap();
        }
        staging.commit(&handle).await;

        assert_eq!(staging.pass_once().await, settled(count as u64));
        assert_eq!(journal.take_requests(), [acp::MAX_CHANGES_PER_REQUEST, 1]);
        assert!(staging.queue().await.is_empty());
    })
    .unwrap()
}

/// A request the provider refuses applied nothing: its changes go again
/// one at a time, so the owner's change lands and only the change the
/// provider refuses on its own is parked.
#[test]
fn a_refused_request_is_sent_again_one_change_at_a_time() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let doc = staging.create(alice(), "shared", None).await;
        let mut manager = add(alice(), &doc, mallory());
        manager.relation = MANAGER;
        staging.on_provider(alice(), manager.clone()).await;

        let handle = staging.begin().await;
        let mut owner = add(alice(), &doc, carol());
        owner.txn = Some(STAGED_BY);
        let mut managed = add(mallory(), &doc, bob());
        managed.txn = Some(STAGED_BY);
        staging.stage(&handle, owner).await.unwrap();
        let refused = staging.stage(&handle, managed).await.unwrap();
        staging.commit(&handle).await;
        manager.op = OwedOp::Delete;
        staging.on_provider(alice(), manager).await;
        staging.remote.take_writes();

        assert_eq!(
            staging.pass_once().await,
            OwedSettlement {
                settled: 1,
                refused: 1,
                ..OwedSettlement::default()
            }
        );
        assert_eq!(journal.take_requests(), [2, 1, 1]);
        assert_eq!(
            staging.remote.take_writes(),
            [(true, doc.clone(), carol().to_string())]
        );
        let queue = staging.queue().await;
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].seq, refused.seq);
        assert!(matches!(queue[0].state, OwedState::Refused { .. }));
        assert!(queue[0].alone);
    })
    .unwrap()
}

/// A request that leaves the journal with nobody knowing its outcome had
/// no effect the node can tell of: its change is to be sent again, and the
/// pass says so, so the drainer runs another without waiting for a commit.
/// The next pass sends it.
#[test]
fn a_change_whose_request_nobody_knows_is_tried_again_without_a_commit() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let doc = staging.create(alice(), "shared", None).await;
        staging.commit_change(add(alice(), &doc, bob())).await;

        journal.forget_next.store(true, Ordering::SeqCst);
        let settlement = staging.pass_once().await;
        assert_eq!(
            settlement,
            OwedSettlement {
                retry: 1,
                ..OwedSettlement::default()
            }
        );
        assert!(settlement.wants_another_pass());
        let queue = staging.queue().await;
        assert_eq!(queue[0].state, OwedState::Staged);
        assert_eq!(queue[0].in_flight, None);
        assert!(staging.remote.take_writes().is_empty());

        let settlement = staging.pass_once().await;
        assert_eq!(settlement, settled(1));
        assert!(!settlement.wants_another_pass());
        assert_eq!(
            staging.remote.take_writes(),
            [(true, doc.clone(), bob().to_string())]
        );
        assert!(staging.queue().await.is_empty());
    })
    .unwrap()
}

/// A parked change is no reason for another pass: only its actor moves it.
#[test]
fn a_parked_change_asks_for_no_other_pass() {
    let parked = OwedSettlement {
        refused: 1,
        awaiting_authority: 1,
        discarded: 1,
        left: 1,
        ..OwedSettlement::default()
    };
    assert!(!parked.wants_another_pass());
    for retried in [
        OwedSettlement {
            failed: 1,
            ..parked
        },
        OwedSettlement { retry: 1, ..parked },
        OwedSettlement {
            provider_unavailable: true,
            ..parked
        },
    ] {
        assert!(retried.wants_another_pass(), "{retried:?}");
    }
}

/// A change the provider cannot take is removed without its request being
/// sent: the provider was asked nothing, so nothing is told as its refusal.
#[test]
fn a_change_the_provider_cannot_take_is_removed_and_not_told_as_refused() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let refusals = Arc::new(Refusals::default());
        staging.gate.watch_owed_refusals(refusals.clone());
        let doc = staging.create(alice(), "shared", None).await;
        let staged = staging.commit_change(add(alice(), &doc, bob())).await;
        assert!(staged.authority_checked);

        journal.unsupported.store(true, Ordering::SeqCst);
        assert_eq!(
            staging.pass_once().await,
            OwedSettlement {
                discarded: 1,
                ..OwedSettlement::default()
            }
        );
        assert!(staging.queue().await.is_empty());
        assert!(journal.take_requests().is_empty());
        assert_eq!(refusals.0.pop(), None);
    })
    .unwrap()
}

/// A change marked in flight when the node last ran on a provider that
/// journals its requests, opened on one that journals none: nothing is left
/// to ask about its request, so its mark is cleared and it is sent, as that
/// provider sends every change.
#[test]
fn a_marked_change_is_sent_by_a_provider_without_a_journal() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let doc = staging.create(alice(), "shared", None).await;
        staging.commit_change(add(alice(), &doc, bob())).await;
        journal.crash_after_journal.store(true, Ordering::SeqCst);
        assert_eq!(staging.pass_once().await, unavailable());
        assert!(staging.queue().await[0].in_flight.is_some());

        let plain = RemoteAcp::new();
        let restarted = gate(&plain, staging.store.clone());
        assert_eq!(pass(&restarted).await, settled(1));
        assert_eq!(
            plain.take_writes(),
            [(true, doc.clone(), bob().to_string())]
        );
        assert!(staging.queue().await.is_empty());
    })
    .unwrap()
}

/// An exact observation of a tuple whose change the drainer marked in
/// flight waits for it, and is refused once its patience is spent with the
/// request still undecided: the provider's answer could predate the change.
/// Once settled, the observation goes on to the provider.
#[test]
fn an_exact_observation_waits_for_a_change_marked_in_flight() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let doc = staging.create(alice(), "shared", None).await;
        staging.commit_change(add(alice(), &doc, bob())).await;
        journal.crash_after_journal.store(true, Ordering::SeqCst);
        assert_eq!(staging.pass_once().await, unavailable());
        assert!(staging.queue().await[0].in_flight.is_some());

        let (owner, reader) = (alice(), bob());
        let observe = || {
            staging
                .gate
                .observe_actor_relationship(acp::ActorRelationshipObservation {
                    requester: &owner,
                    target: &reader,
                    policy: POLICY,
                    resource: RESOURCE,
                    document: &doc,
                    relation: "reader",
                })
        };
        let started = std::time::Instant::now();
        assert!(
            matches!(observe().await, Err(acp::Error::ProviderUnavailable(reason)) if reason == "relationship change is unsettled")
        );
        assert!(
            started.elapsed() >= acp::OBSERVATION_PATIENCE,
            "refused after {:?}, before its patience",
            started.elapsed()
        );

        let restarted = staging.restarted();
        assert_eq!(pass(&restarted).await, settled(1));
        assert!(staging.queue().await.is_empty());
        assert!(
            observe().await.unwrap(),
            "a settled tuple is observed by the provider"
        );
    })
    .unwrap()
}

/// The cases a settle used to abort (#3070) still commit with the drainer
/// sending through the journal: a transaction staging another tuple of a
/// document, staging the same tuple after the change being settled, or
/// reading as a denied identity, commits while a drainer pass marks the
/// document's owed change in flight, sends it and settles it.
#[test]
fn transactions_on_a_document_commit_while_the_drainer_settles_there() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        let doc = staging.create(alice(), "shared", None).await;

        // Another tuple of the document.
        staging.commit_change(add(alice(), &doc, bob())).await;
        let handle = staging.begin().await;
        staging
            .stage(&handle, add(alice(), &doc, carol()))
            .await
            .unwrap();
        assert_eq!(staging.pass_once().await, settled(1));
        // Staging another tuple commits past the drainer's settle.
        staging.commit(&handle).await;

        // The same tuple, after the change the drainer settles.
        let handle = staging.begin().await;
        staging
            .stage(&handle, Change::new(alice(), &doc, OwedOp::Delete, bob()))
            .await
            .unwrap();
        assert_eq!(staging.pass_once().await, settled(1));
        // Staging the same tuple commits past the drainer's settle.
        staging.commit(&handle).await;

        // A decision: Bob is denied by his owed revocation, read in a
        // transaction that writes, while the drainer settles Carol's grant.
        staging.commit_change(add(alice(), &doc, carol())).await;
        let handle = staging.begin().await;
        assert!(staging.reads_in(&handle, bob()).await.is_empty());
        staging
            .stage(&handle, add(alice(), &doc, mallory()))
            .await
            .unwrap();
        let settlement = staging.pass_once().await;
        assert!(settlement.settled >= 1, "{settlement:?}");
        // A decision commits past the drainer's settle.
        staging.commit(&handle).await;

        assert_eq!(staging.pass_once().await, settled(1));
        assert!(staging.queue().await.is_empty());
        assert!(!journal.take_requests().is_empty());
        assert!(!staging.remote.holds(&doc, &bob()));
        assert!(staging.remote.holds(&doc, &mallory()));
    })
    .unwrap()
}

#[test]
fn the_drainer_retries_owed_registrations_and_updates_owed_count_with_bounded_backoff() {
    workers::block_on(async {
        let (staging, journal) = journaled().await;
        staging.remote.down.store(true, Ordering::SeqCst);
        let doc = staging.create(alice(), "retryable", None).await;
        staging.commit_change(add(alice(), &doc, bob())).await;
        assert_eq!(
            staging.gate.owed_count().await.unwrap(),
            OwedCount {
                retryable_registrations: 1,
                parked_registrations: 0,
                retryable_changes: 1,
                parked_changes: 0,
            }
        );

        let drainer_gate = Arc::clone(&staging.gate);
        let task = workers::spawn_background(None, "test::drainer_retry", move || async move {
            drain_owed_changes_with_backoff(
                drainer_gate,
                std::time::Duration::from_millis(15),
                std::time::Duration::from_millis(45),
            )
            .await;
        });

        // While the provider is down, nothing settles and nothing is dropped.
        workers::delay(std::time::Duration::from_millis(60))
            .unwrap()
            .await
            .unwrap();
        assert_eq!(staging.gate.owed_count().await.unwrap().retryable(), 2);

        // Provider recovers: drainer settles registration first, then change,
        // each exactly once, and the visible count reaches zero.
        staging.remote.down.store(false, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while staging.gate.owed_count().await.unwrap().total() > 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "owed work did not drain: {:?}",
                staging.gate.owed_count().await.unwrap()
            );
            workers::delay(std::time::Duration::from_millis(10))
                .unwrap()
                .await
                .unwrap();
        }
        task.abort();
        let _ = workers::timeout(std::time::Duration::from_secs(1), task).await;

        assert_eq!(staging.remote.owner(&doc), Some(alice()));
        assert_eq!(
            staging.remote.registrations.load(Ordering::SeqCst),
            1,
            "registration applied once"
        );
        assert_eq!(
            staging.remote.take_writes(),
            [(true, doc.clone(), bob().to_string())]
        );
        assert_eq!(journal.take_requests(), [1]);
        assert!(staging.queue().await.is_empty());
    })
    .unwrap()
}

#[test]
fn final_registration_refusals_and_exhausted_errors_stay_parked_and_are_not_retried() {
    workers::block_on(async {
        let (staging, _journal) = journaled().await;
        staging.remote.down.store(true, Ordering::SeqCst);
        let refused_doc = staging.create(alice(), "refused", None).await;
        let garbled_doc = staging.create(alice(), "garbled", None).await;
        staging.remote.down.store(false, Ordering::SeqCst);

        // First doc gets a final refusal immediately.
        staging.remote.refuse_object(&refused_doc);
        // Second doc gets unclassified errors until MAX_FAILED_SUBMISSIONS.
        staging
            .remote
            .garble_registration
            .store(true, Ordering::SeqCst);

        let drainer_gate = Arc::clone(&staging.gate);
        let task = workers::spawn_background(None, "test::drainer_final", move || async move {
            drain_owed_changes_with_backoff(
                drainer_gate,
                std::time::Duration::from_millis(10),
                std::time::Duration::from_millis(20),
            )
            .await;
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while staging.gate.owed_count().await.unwrap().retryable() > 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "unclassified registration never reached parked state: {:?}",
                staging.gate.owed_count().await.unwrap()
            );
            workers::delay(std::time::Duration::from_millis(10))
                .unwrap()
                .await
                .unwrap();
        }
        assert_eq!(
            staging.gate.owed_count().await.unwrap(),
            OwedCount {
                retryable_registrations: 0,
                parked_registrations: 2,
                retryable_changes: 0,
                parked_changes: 0,
            }
        );

        let submissions_at_rest = staging.remote.submissions.load(Ordering::SeqCst);
        workers::delay(std::time::Duration::from_millis(80))
            .unwrap()
            .await
            .unwrap();
        assert_eq!(
            staging.remote.submissions.load(Ordering::SeqCst),
            submissions_at_rest,
            "parked final refusals are never retried automatically"
        );
        let entries = staging
            .gate
            .owed_entries(acp::OwedFilter::Actor(&alice()))
            .await
            .unwrap();
        let refused_entry = entries
            .iter()
            .find(|entry| entry.object == refused_doc)
            .unwrap();
        assert!(matches!(refused_entry.state, OwedState::Refused { .. }));
        assert_eq!(refused_entry.attempts, 1);
        let garbled_entry = entries
            .iter()
            .find(|entry| entry.object == garbled_doc)
            .unwrap();
        assert!(matches!(garbled_entry.state, OwedState::Refused { .. }));
        assert_eq!(garbled_entry.attempts, MAX_FAILED_SUBMISSIONS);

        task.abort();
        let _ = workers::timeout(std::time::Duration::from_secs(1), task).await;
    })
    .unwrap()
}

/// A staged relationship change behind a permanently refused registration is
/// counted as parked (matching `OwedEntry::sendable == false`), and neither
/// `settle_owed_changes_once` nor the background drainer resubmits the parked
/// registration.
#[test]
fn a_staged_change_behind_a_refused_registration_counts_as_parked_and_never_resubmits_it() {
    workers::block_on(async {
        let (staging, _journal) = journaled().await;
        staging.remote.down.store(true, Ordering::SeqCst);
        let doc = staging.create(alice(), "parked-reg", None).await;
        staging.commit_change(add(alice(), &doc, bob())).await;
        staging.remote.down.store(false, Ordering::SeqCst);

        // Provider refuses the registration permanently.
        staging.remote.refuse_object(&doc);

        // Pass 1 attempts the registration once and parks it as Refused.
        let first = staging.pass_once().await;
        assert_eq!(
            first,
            OwedSettlement {
                left: 1,
                ..OwedSettlement::default()
            }
        );
        assert!(!first.wants_another_pass());
        let attempts_after_first = staging.remote.submissions.load(Ordering::SeqCst);
        let entries = staging
            .gate
            .owed_entries(acp::OwedFilter::Actor(&alice()))
            .await
            .unwrap();
        let reg_entry = entries
            .iter()
            .find(|entry| entry.what == acp::OwedWhat::Registration && entry.object == doc)
            .unwrap();
        assert!(matches!(reg_entry.state, OwedState::Refused { .. }));
        assert_eq!(reg_entry.attempts, 1);
        assert!(!reg_entry.sendable);
        let chg_entry = entries
            .iter()
            .find(|entry| matches!(entry.what, acp::OwedWhat::Change { .. }) && entry.object == doc)
            .unwrap();
        assert_eq!(chg_entry.state, OwedState::Staged);
        assert!(!chg_entry.sendable);

        // `owed_count` agrees with `OwedEntry::sendable`: the staged change
        // behind the parked registration is counted under `parked_changes`.
        assert_eq!(
            staging.gate.owed_count().await.unwrap(),
            OwedCount {
                retryable_registrations: 0,
                parked_registrations: 1,
                retryable_changes: 0,
                parked_changes: 1,
            }
        );

        // Subsequent passes (change settlement and staged-only registration
        // redrive) must NOT resubmit the parked registration.
        let second = staging.pass_once().await;
        assert_eq!(
            second,
            OwedSettlement {
                left: 1,
                ..OwedSettlement::default()
            }
        );
        let redrive = staging.gate.redrive_staged_registrations().await.unwrap();
        assert_eq!(redrive, acp::RedriveReport::default());
        assert_eq!(
            staging.remote.submissions.load(Ordering::SeqCst),
            attempts_after_first,
            "register_first and redrive_staged_registrations must not resubmit a parked registration"
        );
        let entries_after = staging
            .gate
            .owed_entries(acp::OwedFilter::Actor(&alice()))
            .await
            .unwrap();
        let reg_after = entries_after
            .iter()
            .find(|entry| entry.what == acp::OwedWhat::Registration && entry.object == doc)
            .unwrap();
        assert_eq!(reg_after.attempts, 1);
    })
    .unwrap()
}

/// A combined drainer pass (`drain_owed_once`) must not submit a failing
/// registration twice in the same pass when the same object also has a staged
/// relationship change: `attempts` increments by 1 per pass, not 2.
#[test]
fn a_combined_drainer_pass_does_not_double_attempt_a_failing_registration() {
    workers::block_on(async {
        let (staging, _journal) = journaled().await;
        staging.remote.down.store(true, Ordering::SeqCst);
        let doc = staging.create(alice(), "reg-plus-change", None).await;
        staging.commit_change(add(alice(), &doc, bob())).await;
        staging.remote.down.store(false, Ordering::SeqCst);

        // Provider returns an unclassified error that leaves the registration
        // staged until MAX_FAILED_SUBMISSIONS attempts.
        staging
            .remote
            .garble_registration
            .store(true, Ordering::SeqCst);

        let (registrations, changes) = staging.gate.drain_owed_once().await.unwrap();
        assert_eq!(registrations.settled, 0);
        assert_eq!(registrations.failed, 1);
        assert_eq!(registrations.retryable, 1);
        assert!(registrations.wants_another_pass());
        assert_eq!(
            changes,
            OwedSettlement {
                left: 1,
                ..OwedSettlement::default()
            }
        );

        let entries = staging
            .gate
            .owed_entries(acp::OwedFilter::Actor(&alice()))
            .await
            .unwrap();
        let reg = entries
            .iter()
            .find(|entry| entry.what == acp::OwedWhat::Registration && entry.object == doc)
            .unwrap();
        assert_eq!(
            reg.attempts, 1,
            "a single combined pass must attempt the registration once, not twice"
        );
        assert_eq!(reg.state, OwedState::Staged);

        // Clearing the transient error lets the next combined pass settle both.
        staging
            .remote
            .garble_registration
            .store(false, Ordering::SeqCst);
        let (registrations, changes) = staging.gate.drain_owed_once().await.unwrap();
        assert_eq!(registrations.settled, 1);
        assert_eq!(changes.settled, 1);
        assert_eq!(staging.gate.owed_count().await.unwrap().total(), 0);
    })
    .unwrap()
}

/// An authority-checked grant waiting for fresh authority holds a staged
/// transfer on the same object, which in turn holds a later staged grant on
/// another tuple: `owed_count` classifies all three changes as parked until
/// fresh authority is provided.
#[test]
fn owed_count_classifies_changes_indirectly_held_behind_a_parked_change_as_parked() {
    workers::block_on(async {
        let staging = Staging::new().await;
        let doc = staging.create(alice(), "indirect-hold", None).await;
        let mut manager = Change::new(alice(), &doc, OwedOp::Add, carol());
        manager.relation = super::external_registration::MANAGER;
        staging.on_provider(alice(), manager).await;
        staging.remote.credentials.store(true, Ordering::SeqCst);

        // 1. Stage an authority-checked grant under a delegation that then
        //    expires, parking it as `AwaitingAuthority`.
        staging.remote.carry_delegation(&alice(), "short");
        let grant_one = staging.commit_change(add(alice(), &doc, bob())).await;
        assert!(grant_one.authority_checked);
        staging.remote.expire("short");
        staging.remote.forget_delegation(&alice());
        let first_pass = staging.pass_once().await;
        assert_eq!(first_pass.awaiting_authority, 1);

        // 2. Stage a transfer of the same object (held behind grant_one), then
        //    a later grant on a different tuple (held behind the transfer).
        staging.remote.carry_delegation(&alice(), "live-alice");
        staging.remote.hold_key(&carol());
        let txn = datastore::BasicTxn::new(&*staging.store, 0, false)
            .await
            .unwrap();
        let view = txn.acpstore();
        view.set_scans_validated(true);
        let outbox = staging
            .gate
            .transaction_outbox(&view, acp::StagedCount::new())
            .expect("external outbox");
        let transfer = outbox
            .stage_transfer(acp::StageTransfer {
                txn: None,
                actor: &alice(),
                new_owner: &carol(),
                policy_id: POLICY,
                resource: RESOURCE,
                object: &doc,
            })
            .await
            .unwrap()
            .expect("transfer staged");
        let managers = [super::external_registration::MANAGER.to_string()];
        let grant_two = outbox
            .stage(acp::StageRelationship {
                txn: None,
                actor: &carol(),
                subject: zanzibar::types::Subject::Entity(mallory()),
                policy_id: POLICY,
                resource: RESOURCE,
                object: &doc,
                relation: "reader",
                managing_relations: &managers,
                op: OwedOp::Add,
            })
            .await
            .unwrap();
        drop(outbox);
        drop(view);
        txn.commit().await.unwrap();
        assert!(grant_one.seq < transfer.seq && transfer.seq < grant_two.seq);

        // Settlement leaves both staged entries held while grant_one waits for
        // fresh authority.
        let held_pass = staging.pass_once().await;
        assert_eq!(held_pass.settled, 0);
        assert_eq!(held_pass.left, 2);
        assert!(!held_pass.wants_another_pass());

        // `owed_count` classifies all three changes (grant_one, transfer, and
        // indirectly-blocked grant_two) as parked, agreeing with `sendable`.
        assert_eq!(
            staging.gate.owed_count().await.unwrap(),
            OwedCount {
                retryable_registrations: 0,
                parked_registrations: 0,
                retryable_changes: 0,
                parked_changes: 3,
            }
        );
        let alice_entries = staging
            .gate
            .owed_entries(acp::OwedFilter::Actor(&alice()))
            .await
            .unwrap();
        let carol_entries = staging
            .gate
            .owed_entries(acp::OwedFilter::Actor(&carol()))
            .await
            .unwrap();
        assert!(
            alice_entries
                .iter()
                .chain(carol_entries.iter())
                .all(|entry| !entry.sendable),
            "all three entries must be non-sendable while grant_one awaits authority: {alice_entries:?} {carol_entries:?}"
        );

        // Handing in fresh authority for grant_one unblocks the chain so the
        // remaining two changes become retryable and settle cleanly.
        staging.remote.carry_delegation(&alice(), "fresh");
        let outcome = staging
            .gate
            .reauthorize(&alice(), &acp::OwedRef::Change { seq: grant_one.seq })
            .await
            .unwrap();
        assert!(
            matches!(outcome, acp::OwedOutcome::Settled),
            "expected grant_one to settle on reauthorize: {outcome:?}"
        );
        let unblocked = staging.gate.owed_count().await.unwrap();
        assert_eq!(unblocked.parked_changes, 0);
        if unblocked.total() > 0 {
            let final_pass = staging.pass_once().await;
            assert_eq!(final_pass.settled, unblocked.retryable_changes);
        }
        assert_eq!(staging.gate.owed_count().await.unwrap().total(), 0);
    })
    .unwrap()
}

/// Even when an object owes a sendable registration (`OwedHold::Registration`),
/// a staged change behind a parked predecessor on that object is classified as
/// parked (`sendable = false`) in both `owed_count` and `owed_entries`.
#[test]
fn owed_count_and_entries_mark_change_behind_parked_predecessor_parked_even_with_sendable_registration(
) {
    workers::block_on(async {
        let staging = Staging::new().await;
        let doc = staging.create(alice(), "sendable-reg-parked-pred", None).await;
        staging.remote.credentials.store(true, Ordering::SeqCst);

        // 1. Park an authority-checked grant on `(doc, reader, bob)` as
        //    `AwaitingAuthority`, then stage a second grant on the same tuple.
        staging.remote.carry_delegation(&alice(), "short");
        let parked = staging.commit_change(add(alice(), &doc, bob())).await;
        assert!(parked.authority_checked);
        staging.remote.expire("short");
        staging.remote.forget_delegation(&alice());
        let first_pass = staging.pass_once().await;
        assert_eq!(first_pass.awaiting_authority, 1);

        staging.remote.carry_delegation(&alice(), "live");
        let behind = staging.commit_change(add(alice(), &doc, bob())).await;
        assert!(parked.seq < behind.seq);

        // 2. Record a sendable (`Staged`) pending registration on the same
        //    object (e.g., restored after a voided term).
        let pending = acp::PendingRegistration::new(alice(), POLICY, RESOURCE, &doc)
            .with_authority(Ok(acp::OwedAuthority::NodeKey), false);
        let txn = datastore::BasicTxn::new(&*staging.store, 0, false)
            .await
            .unwrap();
        let view = txn.acpstore();
        acp::PendingRegistrations::new(&view)
            .record(&pending)
            .await
            .unwrap();
        drop(view);
        txn.commit().await.unwrap();

        // Both `owed_count` and `owed_entries` must report the registration as
        // retryable and BOTH changes as parked (`sendable == false`).
        assert_eq!(
            staging.gate.owed_count().await.unwrap(),
            OwedCount {
                retryable_registrations: 1,
                parked_registrations: 0,
                retryable_changes: 0,
                parked_changes: 2,
            }
        );
        let entries = staging
            .gate
            .owed_entries(acp::OwedFilter::Actor(&alice()))
            .await
            .unwrap();
        let change_entries: Vec<_> = entries
            .iter()
            .filter(|entry| matches!(entry.what, acp::OwedWhat::Change { .. }))
            .collect();
        assert_eq!(change_entries.len(), 2);
        for entry in change_entries {
            assert_eq!(entry.held_by, Some(acp::OwedHold::Registration));
            assert!(
                !entry.sendable,
                "change behind parked predecessor must not be sendable even with a sendable registration: {entry:?}"
            );
        }
    })
    .unwrap()
}

impl Staging {
    async fn pass_once(&self) -> OwedSettlement {
        pass(&self.gate).await
    }
}
