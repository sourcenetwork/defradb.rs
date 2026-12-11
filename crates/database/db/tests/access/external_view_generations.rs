//! Cleanup generations distinguish delayed provider answers from current ones.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use db::DB;
use regolith::sync::{Event, SegQueue};
use storage::corekv::Key;
use storage::keys::systemstore::ViewAcpRegistrationKey;
use storage::RegolithStore;

use super::external_registration::{alice, gate, node, RemoteAcp};
use super::external_view_cleanup::{add_view, view_ids, LIVE_VIEW};

const REFUSED_VIEW: &str = r#"type RefusedView @materialized(if: false) @branchable @policy(id: "remote-policy", resource: "users") { name: String }"#;
const ENTER_WAIT: Duration = Duration::from_secs(5);
const RELEASE_WAIT: Duration = Duration::from_secs(15);
const TEST_WAIT: Duration = Duration::from_secs(30);

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.twin")]
fn a_legacy_tombstone_cannot_make_a_delayed_owner_answer_current() {
    workers::block_on_timeout(
        async {
            let sdl = format!("{LIVE_VIEW}\n{REFUSED_VIEW}");
            let ids = view_ids(&sdl).await;
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let remote = RemoteAcp::new();
            remote.refuse_object(&ids[1]);
            let node = node(store.clone(), gate(&remote, store), true).await;

            let txn = node.db.new_txn(false).await.unwrap();
            let systemstore = txn.systemstore().unwrap();
            systemstore
                .set(&ViewAcpRegistrationKey::new(&ids[0]).bytes(), b"cleaned:1")
                .await
                .unwrap();
            drop(systemstore);
            txn.commit().await.unwrap();

            let entered = Arc::new(Event::new());
            let release = Arc::new(Event::new());
            let provider = Arc::downgrade(&remote);
            let object_id = ids[0].clone();
            let lookup_entered = entered.clone();
            let lookup_release = release.clone();
            let held = AtomicBool::new(false);
            remote.on_owner_lookup(Arc::new(move || {
                if provider.upgrade().unwrap().owner(&object_id) == Some(alice())
                    && !held.swap(true, Ordering::SeqCst)
                {
                    // The provider already captured the twin's answer.
                    lookup_entered.set();
                    workers::block_on_timeout(lookup_release.wait(), RELEASE_WAIT)
                        .expect("outer AddView did not release the twin's owner lookup");
                }
            }));

            let twins = Arc::new(SegQueue::new());
            let scheduled = twins.clone();
            let registry = Arc::downgrade(&node.registry);
            let started = AtomicBool::new(false);
            remote.on_registration(Arc::new(move || {
                if started.swap(true, Ordering::SeqCst) {
                    return;
                }
                let registry = registry.upgrade().unwrap();
                scheduled.push(std::thread::spawn(move || {
                    workers::block_on_timeout(add_view(&registry, LIVE_VIEW), TEST_WAIT)
                }));
                workers::block_on_timeout(entered.wait(), ENTER_WAIT)
                    .expect("the twin did not capture the first registration's owner");
            }));

            let outer = add_view(&node.registry, &sdl).await;
            let owner_after_cleanup = remote.owner(&ids[0]);
            release.set();
            twins
                .pop()
                .expect("the outer registration did not start a twin")
                .join()
                .unwrap()
                .unwrap()
                .unwrap();

            let error = outer.unwrap_err();
            assert!(error.to_string().contains("refuses"), "{error}");
            assert_eq!(owner_after_cleanup, None, "the outer cleanup did not run");
            let view = node
                .db
                .get_collection("UserView")
                .unwrap()
                .expect("the twin's view");
            assert_eq!(view.schema().collection_id, ids[0]);
            assert_eq!(
                remote.owner(&ids[0]),
                Some(alice()),
                "the twin committed using the owner answer from before cleanup"
            );
        },
        TEST_WAIT,
    )
    .unwrap();
}

async fn cleaned_generation(db: &DB<RegolithStore>, id: &str) -> u128 {
    let txn = db.new_txn(true).await.unwrap();
    let value = txn
        .systemstore()
        .unwrap()
        .get(&ViewAcpRegistrationKey::new(id).bytes())
        .await
        .unwrap()
        .expect("cleanup left no tombstone");
    std::str::from_utf8(&value)
        .unwrap()
        .strip_prefix("cleaned:")
        .expect("cleanup did not finish")
        .parse()
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.view.add_checks.acp_cleanup.twin")]
fn a_view_cleanup_generation_is_not_reused_after_reopening_the_store() {
    workers::block_on_timeout(
        async {
            let sdl = format!("{LIVE_VIEW}\n{REFUSED_VIEW}");
            let ids = view_ids(&sdl).await;
            let dir = tempfile::tempdir().unwrap();
            let remote = RemoteAcp::new();
            remote.refuse_object(&ids[1]);

            let mut generations = Vec::new();
            for create_schema in [true, false] {
                let store = Arc::new(RegolithStore::open(dir.path()).unwrap());
                let node = node(store.clone(), gate(&remote, store), create_schema).await;
                let error = add_view(&node.registry, &sdl).await.unwrap_err();
                assert!(error.to_string().contains("refuses"), "{error}");
                assert_eq!(remote.owner(&ids[0]), None);
                assert!(node.db.get_collection("UserView").unwrap().is_none());
                let generation = cleaned_generation(&node.db, &ids[0]).await;
                assert!(
                    generation > u128::from(u64::MAX),
                    "legacy token: {generation}"
                );
                generations.push(generation);
                node.db.close().await.unwrap();
            }
            assert_ne!(
                generations[0], generations[1],
                "cleanup reused a generation"
            );
        },
        TEST_WAIT,
    )
    .unwrap();
}
