//! The owner mechanism on a real pool, with a transaction that records what
//! happens to it: routing by the ID's owner, one request at a time in arrival
//! order, the idle sweep against a request that arrived first, transactions
//! on different workers running side by side, and every way a transaction
//! ends without a commit dropping it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::future::join_all;
use regolith::sync::Event;
use workers::{block_on, Config, Placement, Pool, Workers};

use super::{
    Openers, Outcome, OutcomeRecord, OutcomeStore, OwnerKey, Owners, TxnId, Unavailable,
    OUTCOME_CAP, PEER_OUTCOME_CAP,
};

impl OwnerKey for &'static str {
    fn remote(&self) -> bool {
        self.starts_with("peer")
    }
}

/// A transaction that names its worker and records its drop.
struct Probe {
    opened_on: usize,
    log: Vec<String>,
    dropped: Arc<AtomicUsize>,
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

fn pool(workers: usize) -> Pool {
    Pool::start(Config {
        workers: Workers::Count(workers),
        placement: Placement::Unpinned,
        idle_spin: Duration::from_micros(10),
        blocking_threads: 1,
        ..Config::default()
    })
    .unwrap()
}

type Probes = Owners<Probe, &'static str>;

fn begin(owners: &Probes, owner: &'static str, dropped: &Arc<AtomicUsize>) -> TxnId {
    let dropped = dropped.clone();
    block_on(owners.begin(owner, move |_| async move {
        Ok::<_, ()>(Probe {
            opened_on: workers::current_worker().unwrap().index,
            log: Vec::new(),
            dropped,
        })
    }))
    .unwrap()
    .unwrap()
    .unwrap()
}

#[test]
fn a_request_runs_on_the_worker_its_id_names() {
    let owners = Probes::new(pool(3));
    let dropped = Arc::new(AtomicUsize::new(0));
    for _ in 0..12 {
        let id = begin(&owners, "alice", &dropped);
        let (ran_on, opened_on) = block_on(owners.run(id, &"alice", |probe| {
            Box::pin(async move { (workers::current_worker().unwrap().index, probe.opened_on) })
        }))
        .unwrap()
        .unwrap();
        assert_eq!(ran_on, id.owner(3));
        assert_eq!(opened_on, id.owner(3), "the worker that opened it owns it");
    }
    assert_eq!(owners.len(), 12);
}

#[test]
fn requests_for_one_transaction_run_one_at_a_time_in_arrival_order() {
    let owners = Probes::new(pool(2));
    let dropped = Arc::new(AtomicUsize::new(0));
    let id = begin(&owners, "alice", &dropped);
    let requests = (0..16).map(|i| {
        owners.run(id, &"alice", move |probe| {
            Box::pin(async move {
                probe.log.push(format!("start {i}"));
                workers::yield_now().await;
                probe.log.push(format!("end {i}"));
            })
        })
    });
    for done in block_on(join_all(requests)).unwrap() {
        done.unwrap();
    }
    let log = block_on(owners.run(id, &"alice", |probe| {
        Box::pin(async move { std::mem::take(&mut probe.log) })
    }))
    .unwrap()
    .unwrap();
    let expected: Vec<String> = (0..16)
        .flat_map(|i| [format!("start {i}"), format!("end {i}")])
        .collect();
    assert_eq!(log, expected);
}

#[test]
fn a_caller_that_does_not_own_the_transaction_finds_nothing_and_changes_nothing() {
    let owners = Probes::new(pool(1));
    let dropped = Arc::new(AtomicUsize::new(0));
    let id = begin(&owners, "alice", &dropped);
    let foreign = block_on(owners.run(id, &"bob", |probe| {
        Box::pin(async move { probe.log.push("bob".into()) })
    }))
    .unwrap();
    assert_eq!(foreign, Err(Unavailable::NotFound));
    let finished = block_on(owners.finish(id, &"bob", |probe, _token| {
        Box::pin(async move { drop(probe) })
    }))
    .unwrap();
    assert_eq!(finished, Err(Unavailable::NotFound));
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    let log = block_on(owners.finish(id, &"alice", |mut probe, _token| {
        Box::pin(async move { std::mem::take(&mut probe.log) })
    }))
    .unwrap()
    .unwrap();
    assert!(log.is_empty(), "the refused request never ran: {log:?}");
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    assert_eq!(owners.len(), 0);
    let after = block_on(owners.run(id, &"alice", |_| Box::pin(async {}))).unwrap();
    assert_eq!(
        after,
        Err(Unavailable::NotFound),
        "a finished transaction is gone"
    );
}

#[test]
fn the_sweep_never_takes_a_transaction_a_request_reached_first() {
    let owners = Arc::new(Probes::new(pool(1)));
    let dropped = Arc::new(AtomicUsize::new(0));
    let id = begin(&owners, "alice", &dropped);
    let max_idle = Duration::from_millis(50);
    // Idle past the limit before anything else happens.
    std::thread::sleep(max_idle + Duration::from_millis(20));

    let gate = Arc::new(Event::new());
    let entered = Arc::new(Event::new());
    let request = {
        let (owners, gate, entered) = (owners.clone(), gate.clone(), entered.clone());
        std::thread::spawn(move || {
            block_on(owners.run(id, &"alice", move |probe| {
                Box::pin(async move {
                    entered.set();
                    gate.wait().await;
                    probe.log.push("kept".into());
                })
            }))
        })
    };
    block_on(entered.wait()).unwrap();
    // The sweep's message queues behind the request that is running.
    let sweep = {
        let owners = owners.clone();
        std::thread::spawn(move || block_on(owners.expire_idle(Openers::All, max_idle)))
    };
    gate.set();
    assert_eq!(request.join().unwrap().unwrap(), Ok(()));
    assert_eq!(sweep.join().unwrap().unwrap(), Ok(0));
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    assert_eq!(owners.len(), 1);

    std::thread::sleep(max_idle + Duration::from_millis(20));
    assert_eq!(
        block_on(owners.expire_idle(Openers::All, max_idle)).unwrap(),
        Ok(1)
    );
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    let after = block_on(owners.run(id, &"alice", |_| Box::pin(async {}))).unwrap();
    assert_eq!(after, Err(Unavailable::NotFound));
}

#[test]
fn transactions_on_different_workers_run_side_by_side() {
    let owners = Arc::new(Probes::new(pool(2)));
    let dropped = Arc::new(AtomicUsize::new(0));
    let mut by_worker: [Option<TxnId>; 2] = [None, None];
    for _ in 0..256 {
        let id = begin(&owners, "alice", &dropped);
        by_worker[id.owner(2)].get_or_insert(id);
        if by_worker.iter().all(Option::is_some) {
            break;
        }
    }
    let [Some(first), Some(second)] = by_worker else {
        panic!("least-loaded placement never used both workers");
    };
    let gate = Arc::new(Event::new());
    let entered = Arc::new(Event::new());
    let blocked = {
        let (owners, gate, entered) = (owners.clone(), gate.clone(), entered.clone());
        std::thread::spawn(move || {
            block_on(owners.run(first, &"alice", move |_| {
                Box::pin(async move {
                    entered.set();
                    gate.wait().await;
                })
            }))
        })
    };
    block_on(entered.wait()).unwrap();
    let other = block_on(owners.run(second, &"alice", |probe| {
        Box::pin(async move { probe.opened_on })
    }))
    .unwrap();
    assert_eq!(
        other,
        Ok(second.owner(2)),
        "ran while the first worker's request waited"
    );
    gate.set();
    assert_eq!(blocked.join().unwrap().unwrap(), Ok(()));
}

#[test]
fn abandoning_or_dropping_the_registry_ends_the_transaction() {
    let pool = pool(1);
    let owners = Probes::new(pool.clone());
    let dropped = Arc::new(AtomicUsize::new(0));
    let abandoned = begin(&owners, "alice", &dropped);
    owners.abandon(abandoned, &"alice");
    let after = block_on(owners.run(abandoned, &"alice", |_| Box::pin(async {}))).unwrap();
    assert_eq!(after, Err(Unavailable::NotFound), "the abandon came first");
    assert_eq!(dropped.load(Ordering::SeqCst), 1);

    let open: Vec<_> = (0..3).map(|_| begin(&owners, "alice", &dropped)).collect();
    assert_eq!(owners.len(), open.len());
    drop(owners);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while dropped.load(Ordering::SeqCst) < 4 {
        assert!(
            std::time::Instant::now() < deadline,
            "transactions outlived their registry"
        );
        std::thread::yield_now();
    }
    pool.shutdown_blocking().unwrap();
}

#[test]
fn a_commit_whose_waiter_leaves_before_it_begins_still_lands() {
    let owners = Arc::new(Probes::new(pool(1)));
    let dropped = Arc::new(AtomicUsize::new(0));
    let committed = Arc::new(AtomicUsize::new(0));
    let request_entered = Arc::new(Event::new());
    let request_released = Arc::new(Event::new());
    let landed = Arc::new(Event::new());
    let id = begin(&owners, "alice", &dropped);
    let request = {
        let (owners, entered, released) = (
            owners.clone(),
            request_entered.clone(),
            request_released.clone(),
        );
        std::thread::spawn(move || {
            block_on(owners.run(id, &"alice", move |_| {
                Box::pin(async move {
                    entered.set();
                    released.wait().await;
                })
            }))
        })
    };
    block_on(request_entered.wait()).unwrap();
    let waiter = std::thread::spawn({
        let (owners, committed, landed) = (owners.clone(), committed.clone(), landed.clone());
        move || {
            block_on(async {
                workers::timeout(Duration::from_millis(20), async {
                    owners
                        .finish_detached(id, &"alice", |mut txn, _token| {
                            Box::pin(async move {
                                txn.log.push("committed".into());
                                committed.fetch_add(1, Ordering::SeqCst);
                                landed.set();
                                Ok::<(), std::convert::Infallible>(())
                            })
                        })
                        .await
                })
                .await
                .is_err()
            })
        }
    });
    assert!(
        waiter.join().unwrap().unwrap(),
        "the commit wait did not time out while it queued behind a request"
    );
    assert_eq!(
        committed.load(Ordering::SeqCst),
        0,
        "the commit began before its waiter gave up"
    );
    request_released.set();
    assert_eq!(request.join().unwrap().unwrap(), Ok(()));
    block_on(workers::timeout(Duration::from_secs(5), landed.wait()))
        .unwrap()
        .expect("the queued commit never ran after its waiter left");
    let after = block_on(owners.run(id, &"alice", |probe| {
        Box::pin(async move { probe.log.clone() })
    }))
    .unwrap();
    assert_eq!(after, Err(Unavailable::NotFound), "the commit ended it");
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
}

#[test]
fn a_standalone_read_called_on_a_worker_runs_on_that_worker() {
    let pool = pool(4);
    for index in 0..4 {
        let on_pool = pool.clone();
        let ran = block_on(async {
            pool.submit(workers::Target::Worker(index), move || async move {
                let owners = Probes::new(on_pool);
                owners
                    .run_anywhere("read", || async {
                        workers::current_worker().unwrap().index
                    })
                    .await
            })
            .await
            .unwrap()
            .await
        })
        .unwrap()
        .unwrap();
        assert_eq!(
            ran,
            Ok(index),
            "the read stays on the worker it was called from"
        );
    }
    pool.shutdown_blocking().unwrap();
}

#[test]
fn a_standalone_read_called_off_the_workers_runs_on_one() {
    let owners = Probes::new(pool(4));
    let ran = block_on(owners.run_anywhere("read", || async {
        workers::current_worker().map(|worker| worker.index)
    }))
    .unwrap()
    .unwrap();
    assert!(ran.is_some(), "the read runs on a worker of the pool");
}

#[test]
fn an_outcome_is_open_then_final_only_for_its_owner() {
    let owners = Probes::new(pool(1));
    let dropped = Arc::new(AtomicUsize::new(0));
    let id = begin(&owners, "alice", &dropped);

    assert_eq!(owners.outcome(id, &"alice"), Some(Outcome::Open));
    assert_eq!(owners.outcome(id, &"bob"), None);

    let status = owners.outcome_status(id, &"alice").unwrap();
    Outcome::Committing.store(&status);
    assert_eq!(owners.outcome(id, &"alice"), Some(Outcome::Committing));
    Outcome::Committed.store(&status);

    block_on(owners.finish(id, &"alice", |probe, _token| {
        Box::pin(async move { drop(probe) })
    }))
    .unwrap()
    .unwrap();
    assert_eq!(owners.outcome(id, &"alice"), Some(Outcome::Committed));
    assert_eq!(owners.outcome(id, &"bob"), None);
}

#[test]
fn an_id_from_another_start_names_neither_the_live_transaction_nor_its_outcome() {
    let owners = Probes::new(pool(1));
    let dropped = Arc::new(AtomicUsize::new(0));
    let id = begin(&owners, "alice", &dropped);
    let (start, route) = id.key();
    let foreign = TxnId::from_key((start ^ (1u64 << 32), route));
    assert_eq!(foreign.owner(1), id.owner(1));

    assert_eq!(owners.outcome(id, &"alice"), Some(Outcome::Open));
    assert_eq!(owners.outcome(foreign, &"alice"), None);
    assert!(owners.outcome_status(foreign, &"alice").is_none());
    assert_eq!(
        block_on(owners.run(foreign, &"alice", |_| Box::pin(async {}))).unwrap(),
        Err(Unavailable::NotFound)
    );

    let status = owners.outcome_status(id, &"alice").unwrap();
    Outcome::Committed.store(&status);
    block_on(owners.finish(id, &"alice", |probe, _token| {
        Box::pin(async move { drop(probe) })
    }))
    .unwrap()
    .unwrap();
    assert_eq!(owners.outcome(id, &"alice"), Some(Outcome::Committed));
    assert_eq!(owners.outcome(foreign, &"alice"), None);
}

#[test]
fn outcome_retention_keeps_final_results_and_not_open_work() {
    let store: OutcomeStore<&'static str> =
        OutcomeStore::new("local", Duration::from_millis(20), OUTCOME_CAP);
    let now = std::time::Instant::now();
    let id = TxnId::new(1, 0, 1, 17).unwrap();
    let cell = Arc::new(std::sync::atomic::AtomicU8::new(Outcome::Open as u8));
    store.insert(
        id,
        OutcomeRecord {
            status: Arc::clone(&cell),
            owner: "alice",
            finished: now,
        },
    );

    std::thread::sleep(Duration::from_millis(30));
    store.expire(std::time::Instant::now());
    assert_eq!(store.status(id), Some(Outcome::Open));

    store.mark(id, Outcome::Aborted, std::time::Instant::now());
    assert_eq!(store.status(id), Some(Outcome::Aborted));
    std::thread::sleep(Duration::from_millis(30));
    store.expire(std::time::Instant::now());
    assert_eq!(store.status(id), None);
}

#[test]
fn outcome_records_stay_bounded_when_retention_is_disabled() {
    let store: OutcomeStore<&'static str> = OutcomeStore::new("local", Duration::ZERO, 3);
    let now = std::time::Instant::now();
    let later = now + Duration::from_millis(1);
    let latest = now + Duration::from_millis(2);
    for index in 0..4 {
        let finished = match index {
            0 => now,
            1 => later,
            _ => latest,
        };
        let id = TxnId::new(index, 0, 1, 1).unwrap();
        store.insert(
            id,
            OutcomeRecord {
                status: Arc::new(std::sync::atomic::AtomicU8::new(Outcome::Aborted as u8)),
                owner: "alice",
                finished,
            },
        );
    }

    assert_eq!(store.records.len(), 3);
    assert_eq!(store.evictions(), 1);
    assert_eq!(store.status(TxnId::new(0, 0, 1, 1).unwrap()), None);
    assert_eq!(
        store.status(TxnId::new(1, 0, 1, 1).unwrap()),
        Some(Outcome::Aborted)
    );
    assert_eq!(
        store.status(TxnId::new(2, 0, 1, 1).unwrap()),
        Some(Outcome::Aborted)
    );
    assert_eq!(
        store.status(TxnId::new(3, 0, 1, 1).unwrap()),
        Some(Outcome::Aborted)
    );
}

#[test]
fn a_full_outcome_store_evicts_a_final_result_before_a_live_record() {
    let store: OutcomeStore<&'static str> = OutcomeStore::new("local", Duration::ZERO, 3);
    let now = std::time::Instant::now();
    let record = |status: Outcome, age: u64| OutcomeRecord {
        status: Arc::new(std::sync::atomic::AtomicU8::new(status as u8)),
        owner: "alice",
        finished: now + Duration::from_millis(age),
    };
    let live = TxnId::new(0, 0, 1, 1).unwrap();
    let older = TxnId::new(1, 0, 1, 1).unwrap();
    let newer = TxnId::new(2, 0, 1, 1).unwrap();
    store.insert(live, record(Outcome::Open, 0));
    store.insert(older, record(Outcome::Committed, 1));
    store.insert(newer, record(Outcome::Aborted, 2));

    store.insert(TxnId::new(3, 0, 1, 1).unwrap(), record(Outcome::Open, 3));

    assert_eq!(store.evictions(), 1);
    assert_eq!(store.status(live), Some(Outcome::Open));
    assert_eq!(store.status(older), None);
    assert_eq!(store.status(newer), Some(Outcome::Aborted));
}

#[test]
fn a_full_outcome_store_frees_an_eighth_of_its_cap_in_one_pass() {
    let store: OutcomeStore<&'static str> = OutcomeStore::new("local", Duration::ZERO, 16);
    let now = std::time::Instant::now();
    let record = |status: Outcome, age: u64| OutcomeRecord {
        status: Arc::new(std::sync::atomic::AtomicU8::new(status as u8)),
        owner: "alice",
        finished: now + Duration::from_millis(age),
    };
    for index in 0..16 {
        let status = if index < 4 {
            Outcome::Open
        } else {
            Outcome::Committed
        };
        store.insert(TxnId::new(index, 0, 1, 1).unwrap(), record(status, index));
    }

    store.insert(TxnId::new(16, 0, 1, 1).unwrap(), record(Outcome::Open, 16));
    assert_eq!(store.evictions(), 2);
    assert_eq!(store.records.len(), 15);
    for index in 0..4 {
        assert_eq!(
            store.status(TxnId::new(index, 0, 1, 1).unwrap()),
            Some(Outcome::Open)
        );
    }
    assert_eq!(store.status(TxnId::new(4, 0, 1, 1).unwrap()), None);
    assert_eq!(store.status(TxnId::new(5, 0, 1, 1).unwrap()), None);
    assert_eq!(
        store.status(TxnId::new(6, 0, 1, 1).unwrap()),
        Some(Outcome::Committed)
    );

    store.insert(TxnId::new(17, 0, 1, 1).unwrap(), record(Outcome::Open, 17));
    assert_eq!(store.evictions(), 2);
}

#[test]
fn a_full_outcome_store_never_evicts_a_live_record() {
    let store: OutcomeStore<&'static str> = OutcomeStore::new("local", Duration::ZERO, 4);
    let now = std::time::Instant::now();
    let cells: Vec<_> = (0..6)
        .map(|index| {
            let cell = Arc::new(std::sync::atomic::AtomicU8::new(Outcome::Open as u8));
            store.insert(
                TxnId::new(index, 0, 1, 1).unwrap(),
                OutcomeRecord {
                    status: Arc::clone(&cell),
                    owner: "alice",
                    finished: now + Duration::from_millis(index),
                },
            );
            cell
        })
        .collect();
    assert_eq!(store.evictions(), 0);
    assert_eq!(store.records.len(), 6);

    for cell in &cells[..3] {
        Outcome::Committed.store(cell);
    }
    store.insert(
        TxnId::new(6, 0, 1, 1).unwrap(),
        OutcomeRecord {
            status: Arc::new(std::sync::atomic::AtomicU8::new(Outcome::Open as u8)),
            owner: "alice",
            finished: now + Duration::from_millis(6),
        },
    );
    assert_eq!(store.evictions(), 3);
    for index in 0..3 {
        assert_eq!(store.status(TxnId::new(index, 0, 1, 1).unwrap()), None);
    }
    for index in 3..7 {
        assert_eq!(
            store.status(TxnId::new(index, 0, 1, 1).unwrap()),
            Some(Outcome::Open)
        );
    }
}

/// A commit that may have landed leaves `Indeterminate`, a final outcome the
/// status keeps; a refusal leaves `Aborted` (`defra.txn.commit_outcome`).
#[test]
fn a_commit_that_may_have_landed_leaves_a_final_indeterminate_outcome() {
    let io = storage::Error::from(std::io::Error::from_raw_os_error(5)).at_commit();
    let failed: query::Result<()> = Err(query::TransactionError::Storage(io).into());
    assert_eq!(Outcome::of(&failed), Outcome::Indeterminate);
    let lost: query::Result<()> = Err(query::TransactionError::conflict("lost").into());
    assert_eq!(Outcome::of(&lost), Outcome::Aborted);
    assert_eq!(Outcome::of(&Ok(())), Outcome::Committed);
    assert!(Outcome::Indeterminate.is_final());
    assert_eq!(
        Outcome::try_from(Outcome::Indeterminate as u8),
        Ok(Outcome::Indeterminate)
    );
}

/// Graceful pool shutdown drains an in-flight `Owners::run` request to
/// completion before stopping the daemon actor that holds the transaction.
#[test]
fn pool_shutdown_drains_an_in_flight_request_before_stopping_the_actor() {
    let pool = pool(1);
    let owners = Arc::new(Probes::new(pool.clone()));
    let dropped = Arc::new(AtomicUsize::new(0));
    let id = begin(&owners, "alice", &dropped);
    let entered = Arc::new(Event::new());
    let release = Arc::new(Event::new());

    let request = {
        let (owners, entered, release) = (owners.clone(), entered.clone(), release.clone());
        std::thread::spawn(move || {
            block_on(owners.run(id, &"alice", move |probe| {
                Box::pin(async move {
                    entered.set();
                    release.wait().await;
                    probe.log.push("drained".into());
                    probe.log.len()
                })
            }))
        })
    };
    block_on(entered.wait()).unwrap();

    let shutdown_done = Arc::new(Event::new());
    let shutdown = {
        let pool = pool.clone();
        let shutdown_done = shutdown_done.clone();
        std::thread::spawn(move || {
            let result = pool.shutdown_blocking();
            shutdown_done.set();
            result
        })
    };
    // Give the shutdown message time to reach the worker while the request is
    // still waiting on `release`; the worker must wait for the request.
    std::thread::sleep(Duration::from_millis(30));
    assert!(
        !shutdown_done.is_set(),
        "pool shutdown finished while a transaction request was still running"
    );

    release.set();
    assert_eq!(request.join().unwrap().unwrap(), Ok(1));
    shutdown.join().unwrap().unwrap();
}

/// Dropping a cancelled caller's reply whose `Drop` panics must not unwind
/// the transaction actor: subsequent requests on the same transaction still
/// succeed.
#[test]
fn a_cancelled_caller_panicking_reply_drop_does_not_kill_the_actor() {
    struct PanicOnDrop(Arc<Event>);
    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            self.0.set();
            panic!("reply destructor panicked");
        }
    }

    let owners = Arc::new(Probes::new(pool(1)));
    let dropped = Arc::new(AtomicUsize::new(0));
    let id = begin(&owners, "alice", &dropped);
    let entered = Arc::new(Event::new());
    let release = Arc::new(Event::new());
    let reply_dropped = Arc::new(Event::new());

    let waiter = {
        let (owners, entered_signal, entered_wait, release, reply_dropped) = (
            owners.clone(),
            entered.clone(),
            entered.clone(),
            release.clone(),
            reply_dropped.clone(),
        );
        std::thread::spawn(move || {
            block_on(async {
                let run = owners.run(id, &"alice", move |_| {
                    Box::pin(async move {
                        entered_signal.set();
                        release.wait().await;
                        PanicOnDrop(reply_dropped)
                    })
                });
                let _ = futures::future::select(
                    std::pin::pin!(run),
                    std::pin::pin!(entered_wait.wait()),
                )
                .await;
            })
        })
    };
    block_on(entered.wait()).unwrap();
    waiter.join().unwrap().unwrap();

    release.set();
    block_on(workers::timeout(
        Duration::from_secs(5),
        reply_dropped.wait(),
    ))
    .unwrap()
    .expect("the cancelled reply was dropped on the worker");

    let follow_up = block_on(owners.run(id, &"alice", |probe| {
        Box::pin(async move { probe.opened_on })
    }))
    .unwrap();
    assert_eq!(follow_up, Ok(id.owner(1)));
}

#[test]
fn a_peer_filling_its_outcomes_evicts_none_of_the_nodes_own() {
    let owners = Probes::new(pool(1));
    let dropped = Arc::new(AtomicUsize::new(0));
    let end = |owner: &'static str| {
        let id = begin(&owners, owner, &dropped);
        owners.abandon(id, &owner);
        id
    };
    let own = end("alice");
    let first = end("peer 1");
    // Past both caps, so a store shared with the node's own would have lost it.
    for _ in 0..OUTCOME_CAP + PEER_OUTCOME_CAP {
        end("peer 1");
    }
    let stores = &owners.shared.outcomes[0];
    assert_eq!(owners.outcome(own, &"alice"), Some(Outcome::Aborted));
    assert_eq!(owners.outcome(first, &"peer 1"), None);
    assert_eq!(stores.local.evictions(), 0);
    assert!(stores.peers.evictions() > 0);
    assert!(stores.peers.records.len() <= PEER_OUTCOME_CAP);
}

#[test]
fn a_sweep_ends_only_the_transactions_of_the_openers_it_names() {
    let owners = Probes::new(pool(2));
    let dropped = Arc::new(AtomicUsize::new(0));
    let sweep = |openers| block_on(owners.expire_idle(openers, Duration::ZERO)).unwrap();
    let own = begin(&owners, "alice", &dropped);
    let theirs = begin(&owners, "peer 1", &dropped);
    assert_eq!(sweep(Openers::Peers), Ok(1));
    assert_eq!(owners.outcome(theirs, &"peer 1"), Some(Outcome::Aborted));
    assert_eq!(owners.outcome(own, &"alice"), Some(Outcome::Open));
    begin(&owners, "peer 1", &dropped);
    assert_eq!(sweep(Openers::Local), Ok(1));
    assert_eq!(owners.outcome(own, &"alice"), Some(Outcome::Aborted));
    assert_eq!(owners.len(), 1);
}

/// A condition a test waits for.
trait Done: Fn() -> bool {}

impl<Check> Done for Check where Check: Fn() -> bool {}

fn until(done: impl Done) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "still open");
        std::thread::yield_now();
    }
}

/// The caller of `begin` leaves while its transaction opens, or once it is open.
#[test]
fn a_transaction_whose_caller_stopped_waiting_ends() {
    let owners = Probes::new(pool(1));
    for opened_first in [false, true] {
        let dropped = Arc::new(AtomicUsize::new(0));
        let (opening, go_on) = (Arc::new(Event::new()), Arc::new(Event::new()));
        let probe = dropped.clone();
        let (reached, resume) = (opening.clone(), go_on.clone());
        let mut begun = Box::pin(owners.begin("peer 1", move |_| async move {
            reached.set();
            resume.wait().await;
            Ok::<_, ()>(Probe {
                opened_on: 0,
                log: Vec::new(),
                dropped: probe,
            })
        }));
        block_on(async {
            assert!(futures::poll!(&mut begun).is_pending());
            opening.wait().await;
        })
        .unwrap();
        if opened_first {
            go_on.set();
            until(|| owners.len() == 1);
        }
        drop(begun);
        go_on.set();
        until(|| dropped.load(Ordering::SeqCst) == 1);
        assert_eq!(owners.len(), 0);
    }
}

#[test]
fn only_its_owner_abandons_a_transaction() {
    let owners = Probes::new(pool(2));
    let dropped = Arc::new(AtomicUsize::new(0));
    let id = begin(&owners, "peer 1", &dropped);
    let kept = begin(&owners, "peer 2", &dropped);
    owners.abandon(id, &"alice");
    assert_eq!(owners.abandon_all_of(&"alice"), 0);
    assert_eq!(owners.len(), 2);
    assert_eq!(owners.abandon_all_of(&"peer 1"), 1);
    assert_eq!(owners.outcome(kept, &"peer 2"), Some(Outcome::Open));
    assert_eq!(owners.len(), 1);
}

#[test]
fn an_abandon_queued_behind_a_request_marks_the_transaction_aborted() {
    use std::sync::atomic::AtomicU8;

    use regolith::sync::{unbounded, ArrayQueue};

    use super::actor;
    use super::table::{Entry, Table};
    use super::{Outcomes, Shared};

    let (mailbox, inbox) = unbounded();
    let idle = Arc::new(ArrayQueue::new(1));
    let dropped = Arc::new(AtomicUsize::new(0));
    assert!(idle
        .push(Probe {
            opened_on: 0,
            log: Vec::new(),
            dropped,
        })
        .is_ok());
    let id = TxnId::new(0, 0, 1, TxnId::start_token(17)).unwrap();
    let table: Table<Probe, &'static str> = Table::new();
    table.insert(
        id,
        Entry {
            mailbox: mailbox.clone(),
            idle: Arc::clone(&idle),
            key: "peer 1",
            ending: false,
        },
    );
    let shared = Arc::new(Shared {
        tables: Box::new([table]),
        outcomes: Box::new([Outcomes::new()]),
    });
    let status = Arc::new(AtomicU8::new(Outcome::Open as u8));
    shared.outcomes[0].of(true).insert(
        id,
        OutcomeRecord {
            status: Arc::clone(&status),
            owner: "peer 1",
            finished: web_time::Instant::now(),
        },
    );
    let work = actor::work(|probe: Probe, _: &ArrayQueue<Probe>| {
        Box::pin(async move {
            drop(probe);
        })
    });
    assert!(shared.tables[0]
        .send_request(id, &"peer 1", actor::Message::Run(work))
        .is_ok());
    // A disconnect takes the idle transaction before the actor reaches the
    // queued request, and queues the abandon behind it.
    shared.tables[0].abandon(id);
    let mut actor = Box::pin(actor::own(
        Arc::clone(&idle),
        id,
        0,
        true,
        inbox,
        Arc::downgrade(&shared),
        status,
    ));
    // One poll ends it: the abandon it dropped was the last message to come.
    block_on(async {
        assert!(futures::poll!(&mut actor).is_ready());
    })
    .unwrap();
    assert_eq!(
        shared.outcomes[0].of(true).status(id),
        Some(Outcome::Aborted)
    );
    assert_eq!(shared.outcomes[0].of(true).records.len(), 1);
    drop(actor);
    drop(mailbox);
}
