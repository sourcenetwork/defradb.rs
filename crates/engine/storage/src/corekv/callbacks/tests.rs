use std::sync::Arc;

use regolith::sync::SegQueue;

use super::*;

/// What the callbacks of a test saw, in the order they ran.
#[derive(Clone, Default)]
struct Seen(Arc<SegQueue<&'static str>>);

impl Seen {
    fn sync(&self, name: &'static str) -> TxnCallback {
        let seen = self.clone();
        Box::new(move || seen.0.push(name))
    }

    fn future(&self, name: &'static str) -> AsyncTxnCallback {
        let seen = self.clone();
        Box::new(move || Box::pin(async move { seen.0.push(name) }))
    }

    fn hook(&self, name: &'static str) -> CommitHook {
        let seen = self.clone();
        Box::new(move || {
            Box::pin(async move {
                seen.0.push(name);
                Ok(())
            })
        })
    }

    fn take(&self) -> Vec<&'static str> {
        std::iter::from_fn(|| self.0.pop()).collect()
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_registry_is_shareable_without_a_lock() {
    fn shareable<T>()
    where
        T: Send + Sync,
    {
    }
    shareable::<TxnCallbacks>();
}

#[test]
fn a_registry_that_registers_nothing_allocates_nothing() {
    let callbacks = TxnCallbacks::default();
    assert!(callbacks.entries.is_none());
    assert!(callbacks.is_empty());
    let (committed, aborted) = callbacks.into_ends();
    assert!(committed.events.is_empty() && committed.hooks.is_empty());
    assert!(aborted.sync.is_empty() && aborted.asynchronous.is_empty());
}

/// Each end gets only its own callbacks, every kind in registration order,
/// through a savepoint and an append.
#[test]
fn each_end_runs_its_own_callbacks_async_first_in_registration_order() {
    workers::block_on(async {
        let seen = Seen::default();
        let mut callbacks = TxnCallbacks::default();
        callbacks
            .on_commit(OnCommit::Sync(seen.sync("sync-1")))
            .unwrap();
        callbacks.on_abort(OnAbort::Sync(seen.sync("abort-1")));
        let mark = callbacks.mark();
        callbacks
            .on_commit(OnCommit::Sync(seen.sync("rolled back")))
            .unwrap();
        callbacks.on_abort(OnAbort::Sync(seen.sync("rolled back")));
        callbacks.truncate(mark);
        assert_eq!(callbacks.len(), 2);
        callbacks
            .on_commit(OnCommit::Async(seen.future("async-1")))
            .unwrap();
        callbacks
            .on_commit(OnCommit::Ordered(seen.sync("event-1")))
            .unwrap();
        callbacks
            .on_commit(OnCommit::OrderedAsync(seen.hook("hook-1")))
            .unwrap();
        callbacks.on_abort(OnAbort::Async(seen.future("abort-async-1")));
        let mut more = TxnCallbacks::default();
        more.on_commit(OnCommit::Sync(seen.sync("sync-2"))).unwrap();
        more.on_commit(OnCommit::Async(seen.future("async-2")))
            .unwrap();
        more.on_commit(OnCommit::Ordered(seen.sync("event-2")))
            .unwrap();
        more.on_abort(OnAbort::Sync(seen.sync("abort-2")));
        callbacks.append(more);
        callbacks.append(TxnCallbacks::default());

        let (committed, aborted) = callbacks.into_ends();
        for event in committed.events {
            event();
        }
        for hook in committed.hooks {
            hook().await.unwrap();
        }
        assert_eq!(seen.take(), ["event-1", "event-2", "hook-1"]);
        committed.then.run().await;
        assert_eq!(seen.take(), ["async-1", "async-2", "sync-1", "sync-2"]);
        aborted.run().await;
        assert_eq!(seen.take(), ["abort-async-1", "abort-1", "abort-2"]);
    })
    .unwrap()
}

/// A read-only transaction never gets a commit receipt, so it refuses what is
/// ordered by one and takes everything else.
#[test]
fn a_read_only_registry_refuses_only_ordered_work() {
    let seen = Seen::default();
    let mut callbacks = TxnCallbacks::new(true);
    assert!(matches!(
        callbacks.on_commit(OnCommit::Ordered(seen.sync("event"))),
        Err(Error::ReadOnlyTxn)
    ));
    assert!(matches!(
        callbacks.on_commit(OnCommit::OrderedAsync(seen.hook("hook"))),
        Err(Error::ReadOnlyTxn)
    ));
    assert!(matches!(
        callbacks.on_commit(OnCommit::OrderedAndWait(seen.sync("publication"))),
        Err(Error::ReadOnlyTxn)
    ));
    callbacks
        .on_commit(OnCommit::Sync(seen.sync("sync")))
        .unwrap();
    callbacks
        .on_commit(OnCommit::Async(seen.future("async")))
        .unwrap();
    callbacks.on_abort(OnAbort::Sync(seen.sync("abort")));
    assert_eq!(callbacks.len(), 3);
}

/// An end that cannot await spawns its async callbacks before it runs the
/// sync ones, which may wait for them.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_end_that_cannot_await_spawns_its_async_callbacks_first() {
    workers::block_on(async {
        let (started, wait) = std::sync::mpsc::channel();
        let mut callbacks = TxnCallbacks::default();
        callbacks.on_abort(OnAbort::Async(Box::new(move || {
            Box::pin(async move { started.send(()).unwrap() })
        })));
        callbacks.on_abort(OnAbort::Sync(Box::new(move || {
            wait.recv_timeout(std::time::Duration::from_secs(5))
                .expect("the async callback was spawned before the sync one ran");
        })));
        let (_, aborted) = callbacks.into_ends();
        aborted.run_now();
    })
    .unwrap()
}

#[test]
fn the_helpers_build_each_shape() {
    let seen = Seen::default();
    let recorded = seen.clone();
    make_callback(move || recorded.0.push("sync"))();
    assert_eq!(seen.take(), ["sync"]);
    let _future: AsyncTxnCallback = make_async_callback(|| async {});
}

impl Seen {
    fn before(&self, name: &'static str) -> BeforeCommit {
        let seen = self.clone();
        Box::new(move || {
            seen.0.push(name);
            Ok(())
        })
    }
}

/// With no before-commit work registered, the pass does nothing and builds
/// nothing, even when other callbacks are registered.
#[test]
fn a_registry_without_before_commit_work_skips_the_pass() {
    let mut empty = TxnCallbacks::default();
    empty.run_before_commit().unwrap();
    assert!(empty.entries.is_none());

    let seen = Seen::default();
    let mut callbacks = TxnCallbacks::default();
    callbacks
        .on_commit(OnCommit::Sync(seen.sync("commit")))
        .unwrap();
    assert!(!callbacks.before);
    callbacks.run_before_commit().unwrap();
    assert_eq!(callbacks.len(), 1);
    assert!(seen.take().is_empty());
}

/// Before-commit work runs in registration order, and every other callback
/// keeps its place for its own end.
#[test]
fn before_commit_work_runs_in_order_and_leaves_the_other_callbacks() {
    workers::block_on(async {
        let seen = Seen::default();
        let mut callbacks = TxnCallbacks::default();
        callbacks
            .on_commit(OnCommit::Sync(seen.sync("commit 1")))
            .unwrap();
        callbacks.before_commit(seen.before("before 1"));
        callbacks.on_abort(OnAbort::Sync(seen.sync("abort")));
        callbacks.before_commit(seen.before("before 2"));
        callbacks
            .on_commit(OnCommit::Sync(seen.sync("commit 2")))
            .unwrap();

        callbacks.run_before_commit().unwrap();
        assert_eq!(seen.take(), ["before 1", "before 2"]);
        assert_eq!(callbacks.len(), 3);
        callbacks.run_before_commit().unwrap();
        assert!(seen.take().is_empty(), "before-commit work runs once");

        let (committed, aborted) = callbacks.into_ends();
        committed.then.run().await;
        assert_eq!(seen.take(), ["commit 1", "commit 2"]);
        aborted.run().await;
        assert_eq!(seen.take(), ["abort"]);
    })
    .unwrap()
}

/// The first error stops the pass: the work after it does not run, and the
/// error is what the commit returns.
#[test]
fn a_failing_before_commit_stops_the_pass_with_its_error() {
    let seen = Seen::default();
    let mut callbacks = TxnCallbacks::default();
    callbacks.before_commit(seen.before("first"));
    callbacks.before_commit(Box::new(|| Err(Error::Other("refused".into()))));
    callbacks.before_commit(seen.before("never"));
    let error = callbacks.run_before_commit().unwrap_err();
    assert!(error.to_string().contains("refused"), "{error}");
    assert_eq!(seen.take(), ["first"]);
}

#[test]
fn a_publication_waits_for_its_ordered_event() {
    workers::block_on(async {
        let seen = Seen::default();
        let mut callbacks = TxnCallbacks::new(false);
        callbacks
            .on_commit(OnCommit::OrderedAndWait(seen.sync("publication")))
            .unwrap();
        let (mut committed, _) = callbacks.into_ends();
        let wait = committed.then.run();
        futures::pin_mut!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        assert!(seen.take().is_empty());
        committed.events.pop().unwrap()();
        wait.await;
        assert_eq!(seen.take(), ["publication"]);
    })
    .unwrap();
}

#[test]
fn a_panicking_publication_releases_its_waiter() {
    workers::block_on(async {
        let mut callbacks = TxnCallbacks::new(false);
        callbacks
            .on_commit(OnCommit::OrderedAndWait(Box::new(|| {
                panic!("publication failed")
            })))
            .unwrap();
        let (mut committed, _) = callbacks.into_ends();
        let wait = committed.then.run();
        futures::pin_mut!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        let event = committed.events.pop().unwrap();
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(event)).is_err());
        wait.await;
    })
    .unwrap();
}

/// A registry nobody took the ends of belongs to a transaction that ended
/// without a commit: only its abort callbacks run, once.
#[test]
fn a_dropped_registry_runs_only_its_abort_callbacks() {
    let seen = Seen::default();
    let mut callbacks = TxnCallbacks::default();
    callbacks
        .on_commit(OnCommit::Sync(seen.sync("commit")))
        .unwrap();
    callbacks.on_abort(OnAbort::Sync(seen.sync("abort-1")));
    let mut appended = TxnCallbacks::default();
    appended.on_abort(OnAbort::Sync(seen.sync("abort-2")));
    callbacks.append(appended);
    assert!(seen.take().is_empty(), "appending ends nothing");
    drop(callbacks);
    assert_eq!(seen.take(), ["abort-1", "abort-2"]);
}

#[test]
fn a_commit_forgets_its_abort_callbacks() {
    let seen = Seen::default();
    let mut callbacks = TxnCallbacks::default();
    callbacks.on_abort(OnAbort::Sync(seen.sync("sync")));
    callbacks.on_abort(OnAbort::Async(seen.future("async")));
    callbacks.into_ends().1.forget();
    assert!(seen.take().is_empty());
}

/// Dropped while it awaits an async callback, a run leaves that callback and
/// every one after it to run, and none of them twice.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_run_dropped_half_way_still_finishes_every_callback() {
    crate::backends::test_suite::on_workers(|| async {
        let seen = Seen::default();
        let (release, finished) = (Arc::new(Event::new()), Arc::new(Event::new()));
        let mut callbacks = TxnCallbacks::default();
        callbacks.on_abort(OnAbort::Async(seen.future("first")));
        let (held, waits) = (seen.clone(), Arc::clone(&release));
        callbacks.on_abort(OnAbort::Async(Box::new(move || {
            Box::pin(async move {
                held.0.push("held");
                waits.wait().await;
                held.0.push("released");
            })
        })));
        let (last, done) = (seen.clone(), Arc::clone(&finished));
        callbacks.on_abort(OnAbort::Async(Box::new(move || {
            Box::pin(async move {
                last.0.push("last");
                done.set();
            })
        })));
        callbacks.on_abort(OnAbort::Sync(seen.sync("sync")));

        let mut run = Box::pin(callbacks.into_ends().1.run());
        assert!(futures::poll!(run.as_mut()).is_pending());
        assert_eq!(seen.take(), ["first", "held"]);
        drop(run);
        assert_eq!(
            seen.take(),
            ["sync"],
            "a drop cannot wait for the async ones"
        );
        release.set();
        workers::timeout(std::time::Duration::from_secs(5), finished.wait())
            .await
            .unwrap();
        assert_eq!(seen.take(), ["released", "last"]);
    });
}

/// An async abort callback that panics, under way at the drop, when it is
/// called or while it is polled, stops none behind it: the one behind each of
/// the three runs, and every callback runs exactly once, the async ones in
/// registration order and the sync one at the drop.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_panicking_async_abort_callback_does_not_stop_the_ones_behind_it() {
    crate::backends::test_suite::on_workers(|| async {
        let seen = Seen::default();
        let (release, finished) = (Arc::new(Event::new()), Arc::new(Event::new()));
        let mut callbacks = TxnCallbacks::default();
        let (resumed, waits) = (seen.clone(), Arc::clone(&release));
        callbacks.on_abort(OnAbort::Async(Box::new(move || {
            Box::pin(async move {
                waits.wait().await;
                resumed.0.push("resumed");
                panic!("resumed");
            })
        })));
        callbacks.on_abort(OnAbort::Async(seen.future("behind resumed")));
        let called = seen.clone();
        callbacks.on_abort(OnAbort::Async(Box::new(
            move || -> MaybeBoxFuture<'static, ()> {
                called.0.push("called");
                panic!("called");
            },
        )));
        callbacks.on_abort(OnAbort::Async(seen.future("behind called")));
        let polled = seen.clone();
        callbacks.on_abort(OnAbort::Async(Box::new(
            move || -> MaybeBoxFuture<'static, ()> {
                Box::pin(async move {
                    polled.0.push("polled");
                    panic!("polled");
                })
            },
        )));
        callbacks.on_abort(OnAbort::Async(seen.future("behind polled")));
        callbacks.on_abort(OnAbort::Sync(seen.sync("sync")));
        let (last, done) = (seen.clone(), Arc::clone(&finished));
        callbacks.on_abort(OnAbort::Async(Box::new(move || {
            Box::pin(async move {
                last.0.push("last");
                done.set();
            })
        })));

        let mut run = Box::pin(callbacks.into_ends().1.run());
        assert!(futures::poll!(run.as_mut()).is_pending());
        drop(run);
        assert_eq!(seen.take(), ["sync"]);
        release.set();
        workers::timeout(std::time::Duration::from_secs(5), finished.wait())
            .await
            .expect("the callback behind the panicking ones ran");
        assert_eq!(
            seen.take(),
            [
                "resumed",
                "behind resumed",
                "called",
                "behind called",
                "polled",
                "behind polled",
                "last",
            ]
        );
    });
}

/// A panic that ends a transaction still runs its abort callbacks, and one of
/// them panicking too neither aborts the process nor stops the next.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_panic_that_ends_a_transaction_runs_every_abort_callback() {
    let seen = Seen::default();
    let registered = seen.clone();
    let panic = std::panic::catch_unwind(AssertUnwindSafe(move || {
        let mut callbacks = TxnCallbacks::default();
        callbacks.on_abort(OnAbort::Sync(registered.sync("before")));
        callbacks.on_abort(OnAbort::Sync(Box::new(|| panic!("the callback's own"))));
        callbacks.on_abort(OnAbort::Sync(registered.sync("after")));
        panic!("the transaction's work");
    }))
    .unwrap_err();
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"the transaction's work")
    );
    assert_eq!(seen.take(), ["before", "after"]);
}

/// With nothing else unwinding, a callback's panic reaches the caller, after
/// the callbacks that follow it ran.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_abort_callback_that_panics_unwinds_once_the_others_ran() {
    let seen = Seen::default();
    let mut callbacks = TxnCallbacks::default();
    callbacks.on_abort(OnAbort::Sync(Box::new(|| panic!("refused"))));
    callbacks.on_abort(OnAbort::Sync(seen.sync("after")));
    assert!(std::panic::catch_unwind(AssertUnwindSafe(move || drop(callbacks))).is_err());
    assert_eq!(seen.take(), ["after"]);
}
