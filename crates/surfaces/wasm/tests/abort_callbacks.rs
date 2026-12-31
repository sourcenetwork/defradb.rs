//! The async abort callbacks of a transaction the page drops.
//!
//! In a binary of its own: the page keeps its worker once a client has started
//! one, so a page that ran a client test first cannot show a drop without it.

#![cfg(target_arch = "wasm32")]

use std::pin::pin;
use std::sync::Arc;

use regolith::sync::Event;
use storage::corekv::{OnAbort, Store};
use storage::RegolithStore;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

async fn a_dropped_transaction_runs_its_async_callback() {
    let store = RegolithStore::in_memory().unwrap();
    let mut txn = store.new_txn(false).await.unwrap();
    let ran = Arc::new(Event::new());
    let done = Arc::clone(&ran);
    txn.on_abort(OnAbort::Async(Box::new(move || {
        Box::pin(async move {
            gloo_timers::future::TimeoutFuture::new(0).await;
            done.set();
        })
    })));
    drop(txn);
    assert!(!ran.is_set(), "a drop does not wait for them");
    let deadline = gloo_timers::future::TimeoutFuture::new(5_000);
    futures::future::select(pin!(ran.wait()), deadline).await;
    assert!(ran.is_set(), "the async abort callback never ran");
}

/// They run on the browser's event loop while the page has no worker, and on
/// the page's worker once it has one.
#[wasm_bindgen_test]
async fn a_dropped_transaction_runs_its_async_callbacks_with_and_without_a_worker() {
    assert!(!workers::on_worker());
    a_dropped_transaction_runs_its_async_callback().await;

    let _pool = edge::page_pool(storage::with_worker_io(workers::Config::default())).unwrap();
    assert!(workers::on_worker());
    a_dropped_transaction_runs_its_async_callback().await;
}
