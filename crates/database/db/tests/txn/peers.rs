//! Transactions peers begin: who may use one, how many a peer may have open,
//! and what ends the ones it leaves behind. No boundary serves a peer's
//! transactions yet, so the peer is named on the context as one will.
//!
//! Issue: #4758.

use std::sync::Arc;
use std::time::Duration;

use db::txn::registry::{DbTransactionRegistry, TxnOwnership};
use db::{DbOptions, DB};
use defra_core::RequestContext;
use events::Bus;
use query::error::TransactionError;
use query::txn::{txn_job, TransactionOutcome, TransactionRegistry};
use query::TransactionHandle;
use storage::RegolithStore;

const FULL: &str = "too many open transactions over P2P: at most 32 per peer and 1024 in all";

fn acting(identity: Option<&str>) -> RequestContext {
    RequestContext::default().with_identity(identity.map(str::to_owned))
}

fn from(peer: &str, identity: Option<&str>) -> RequestContext {
    acting(identity).with_remote_peer(peer)
}

fn node(ownership: TxnOwnership) -> (Arc<DbTransactionRegistry>, Arc<events::ChannelBus>) {
    let bus = Arc::new(events::ChannelBus::default());
    let options = DbOptions {
        development: true,
        ..Default::default()
    };
    let mut db = DB::with_options(RegolithStore::in_memory().unwrap(), options).unwrap();
    db.set_event_bus(bus.clone());
    let registry = DbTransactionRegistry::new(Arc::new(db)).with_ownership(ownership);
    (Arc::new(registry), bus)
}

async fn touch(
    registry: &DbTransactionRegistry,
    context: &RequestContext,
    handle: &TransactionHandle,
) -> query::Result<()> {
    registry
        .run_as(context, handle, None, txn_job(|_| Box::pin(async {})))
        .await
}

fn not_found<T>(answer: query::Result<T>) -> bool {
    matches!(
        answer,
        Err(query::QueryError::Transaction(TransactionError::NotFound(
            _
        )))
    )
}

#[test]
fn a_transaction_is_reached_only_by_the_party_that_began_it() {
    let alice = Some("did:key:alice");
    // Each caller with its party: the callers of one party share.
    let callers = [
        ("local alice", acting(alice)),
        ("remote alice", from("p1", alice)),
        ("remote alice", from("p2", alice)),
        ("remote bob", from("p1", Some("did:key:bob"))),
        ("p1", from("p1", None)),
        ("p2", from("p2", None)),
        ("local nobody", acting(None)),
    ];
    for ownership in [TxnOwnership::ByIdentity, TxnOwnership::Embedder] {
        let (registry, _bus) = node(ownership);
        workers::block_on(async {
            for (party, opener) in &callers {
                for (other, caller) in &callers {
                    let local = party.starts_with("local") && other.starts_with("local");
                    let may = party == other || (local && ownership == TxnOwnership::Embedder);
                    let label = format!("{other} on a transaction of {party}, {ownership:?}");
                    let handle = registry.begin_as(opener, false).await.unwrap();
                    if may {
                        touch(&registry, caller, &handle).await.expect(&label);
                        assert_eq!(
                            registry.outcome_as(caller, &handle).await.expect(&label),
                            TransactionOutcome::Open,
                            "{label}"
                        );
                        registry.commit_as(caller, &handle).await.expect(&label);
                        continue;
                    }
                    assert!(
                        not_found(touch(&registry, caller, &handle).await),
                        "{label}"
                    );
                    assert!(
                        not_found(registry.outcome_as(caller, &handle).await),
                        "{label}"
                    );
                    assert!(
                        not_found(registry.commit_as(caller, &handle).await),
                        "{label}"
                    );
                    assert!(
                        not_found(registry.discard_as(caller, &handle).await),
                        "{label}"
                    );
                    registry.abandon(caller, &handle);
                    touch(&registry, opener, &handle).await.expect(&label);
                    registry.abandon(opener, &handle);
                    assert!(
                        not_found(touch(&registry, opener, &handle).await),
                        "{label}"
                    );
                }
            }
        })
        .unwrap();
        assert_eq!(registry.active_transaction_count().unwrap(), 0);
    }
}

#[test]
fn a_peer_is_charged_for_what_it_began_whatever_identity_it_uses() {
    let (registry, _bus) = node(TxnOwnership::ByIdentity);
    let identity = |number: usize| format!("did:key:made-up-{number}");
    workers::block_on(async {
        let mut handles = Vec::new();
        for number in 0..32 {
            let context = from("p1", Some(&identity(number)));
            handles.push(registry.begin_as(&context, false).await.unwrap());
        }
        let full = async |context: RequestContext| {
            let error = registry.begin_as(&context, false).await.unwrap_err();
            assert_eq!(error.to_string(), FULL);
        };
        full(from("p1", Some("did:key:one-more"))).await;
        full(from("p1", None)).await;
        // Another peer, and the node's own clients, have room.
        let elsewhere = from("p2", Some(&identity(0)));
        let theirs = registry.begin_as(&elsewhere, false).await.unwrap();
        let own = registry.begin_as(&acting(None), false).await.unwrap();

        // Going on with it from another peer does not move the charge.
        touch(&registry, &elsewhere, &handles[0]).await.unwrap();
        full(from("p1", None)).await;

        // Each way to end one gives its place back.
        let ends = [
            registry.commit_as(&elsewhere, &handles[0]).await,
            registry
                .discard_as(&from("p1", Some(&identity(1))), &handles[1])
                .await,
        ];
        assert!(ends.iter().all(Result::is_ok), "{ends:?}");
        registry.abandon(&from("p1", Some(&identity(2))), &handles[2]);
        for _ in 0..3 {
            registry.begin_as(&from("p1", None), false).await.unwrap();
        }
        full(from("p1", None)).await;
        registry.commit_as(&elsewhere, &theirs).await.unwrap();
        registry.commit_as(&acting(None), &own).await.unwrap();
        registry
            .cleanup_stale_transactions(Duration::ZERO)
            .await
            .unwrap();
        registry.begin_as(&from("p1", None), false).await.unwrap();
    })
    .unwrap();
}

#[test]
fn a_transaction_that_fails_to_open_takes_no_place() {
    let (registry, _bus) = node(TxnOwnership::ByIdentity);
    workers::block_on(async {
        registry.db().close().await.unwrap();
        for _ in 0..40 {
            let error = registry
                .begin_as(&from("p1", None), false)
                .await
                .unwrap_err();
            assert_ne!(error.to_string(), FULL);
        }
    })
    .unwrap();
}

#[test]
fn a_peer_that_disconnects_ends_only_what_nobody_else_can_reach() {
    let (registry, bus) = node(TxnOwnership::ByIdentity);
    let cleanup = registry.start_peer_transaction_cleanup();
    let alice = Some("did:key:alice");
    let change = |peer: &str, connected| {
        bus.publish(events::Message::peer_connection(
            events::PeerConnectionData {
                peer_id: peer.to_owned(),
                connected,
            },
        ));
    };
    workers::block_on(async {
        let anonymous = from("p1", None);
        let begun = registry.begin_as(&anonymous, false).await.unwrap();
        let survivors = [from("p1", alice), from("p2", None), acting(None)];
        let mut handles = Vec::new();
        for context in &survivors {
            handles.push(registry.begin_as(context, false).await.unwrap());
        }
        // Handled in order, so the disconnect of `p1` is the one that ends it.
        change("p1", true);
        change("p3", false);
        touch(&registry, &anonymous, &begun).await.unwrap();
        change("p1", false);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !not_found(touch(&registry, &anonymous, &begun).await) {
            assert!(std::time::Instant::now() < deadline, "still open");
        }
        for (context, handle) in survivors.iter().zip(&handles) {
            touch(&registry, context, handle).await.unwrap();
        }
        cleanup.abort();
    })
    .unwrap();
}

#[test]
fn a_peers_dropped_guard_ends_its_transaction() {
    let (registry, _bus) = node(TxnOwnership::ByIdentity);
    let db = registry.db().clone();
    let runner = query::QueryRunner::with_arc_registry_and_provider(
        db::LensedAutoCommitFetcher::new(db.clone()),
        db::DbCollectionProvider::new_arc(db),
        registry.clone(),
    );
    workers::block_on(async {
        for context in [from("p1", None), from("p1", Some("did:key:alice"))] {
            let guard = query::TransactionGuard::begin_as(&runner, context, false)
                .await
                .unwrap();
            assert_eq!(registry.active_transaction_count().unwrap(), 1);
            drop(guard);
            assert_eq!(registry.active_transaction_count().unwrap(), 0);
        }
    })
    .unwrap();
}
