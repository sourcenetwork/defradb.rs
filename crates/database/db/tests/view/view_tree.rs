//! Each generation's view-level tree (The view-level tree in #3647,
//! `ViewTreeEntry`): edited as the position keys move, with the root they
//! build, the same on two nodes holding the same sources; and none for a
//! `Dagless` view, whose generations hold plain rows.

use std::sync::Arc;

use cid::Cid;
use db::{CollectionSelector, DB};
use document::Document;
use query::mutator::DocMutator;
use schema::CollectionVersion;
use serde_json::json;
use storage::corekv::{IterOptions, Store};
use storage::keys::view::ViewPositionKey;
use storage::stores::prolly_nodes::ProllyNodes;
use storage::RegolithStore;
use views::single::{serve_winner, Served};
use views::tree::{self, PersistedRoot, TreeEdits};

const USERS: &str = "type Users { name: String }";

/// A node holding `names` as users, in that order, and a Single view over
/// their names, stored as `storage` says.
async fn node(names: &[String], storage: &str) -> (Arc<DB>, CollectionVersion) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), USERS)
        .await
        .unwrap();
    let schema = query::parse_sdl(USERS).unwrap().remove(0);
    let mutator = db::AutoCommitMutator::new(Arc::clone(&db));
    for name in names {
        let mut doc = Document::new(schema.clone());
        doc.set("name", name.as_str()).unwrap();
        mutator.create("Users", doc).await.unwrap();
    }
    let view = db::DbTransactionRegistry::new(Arc::clone(&db))
        .add_view(
            &defra_core::RequestContext::ambient(),
            "Users { name }",
            &format!("type UserView @storage(mode: {storage}) {{ name: String }}"),
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap()
        .remove(0);
    (db, view)
}

fn names(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("user {index}")).collect()
}

async fn serving(db: &DB, view: &CollectionVersion) -> u64 {
    let txn = db.new_txn(true).await.unwrap();
    views::generation::serving_generation(&txn.headstore().unwrap(), view.root_id)
        .await
        .unwrap()
        .expect("the view serves a generation")
}

async fn kept_root(db: &DB, view: &CollectionVersion, generation: u64) -> PersistedRoot {
    let txn = db.new_txn(true).await.unwrap();
    tree::persisted_root(&txn.headstore().unwrap(), view.root_id, generation)
        .await
        .unwrap()
}

/// The root the generation's positions build, as a kept root would say it.
async fn built_root(db: &DB, view: &CollectionVersion, generation: u64) -> PersistedRoot {
    let txn = db.new_txn(true).await.unwrap();
    let (_, built) = tree::build_in_memory(&txn.datastore().unwrap(), view.root_id, generation)
        .await
        .unwrap();
    PersistedRoot::Kept(built.root())
}

/// How many prolly tree nodes the store holds.
async fn stored_nodes(db: &DB) -> usize {
    let txn = db.store().new_txn(true).await.unwrap();
    let mut iter = txn
        .iterator(
            IterOptions::new()
                .with_prefix(b"t".to_vec())
                .with_keys_only(true),
        )
        .await
        .unwrap();
    let mut count = 0;
    while iter.next().await.unwrap().is_some() {
        count += 1;
    }
    iter.close().await.unwrap();
    txn.discard();
    count
}

/// Runs the prolly-node reclaim over every node key; how many it deleted.
async fn reclaim(db: &DB) -> usize {
    let store = db.store().as_ref();
    let mut marks = ProllyNodes::mark(store).await.unwrap();
    ProllyNodes::reclaim(store, &mut marks, None, usize::MAX >> 1)
        .await
        .unwrap()
        .deleted
}

#[test]
fn two_nodes_with_the_same_sources_have_equal_roots() {
    workers::block_on(async {
        let names = names(100);
        let mut reversed = names.clone();
        reversed.reverse();
        let (first, first_view) = node(&names, "Materialized").await;
        let (second, second_view) = node(&reversed, "Materialized").await;
        let first_generation = serving(&first, &first_view).await;
        let PersistedRoot::Kept(root) = kept_root(&first, &first_view, first_generation).await
        else {
            panic!("a Materialized view keeps its tree");
        };
        assert!(root.is_some());
        let second_generation = serving(&second, &second_view).await;
        assert_eq!(
            kept_root(&second, &second_view, second_generation).await,
            PersistedRoot::Kept(root)
        );
        assert_eq!(
            built_root(&first, &first_view, first_generation).await,
            PersistedRoot::Kept(root),
            "the kept tree is the one its positions build"
        );
    })
    .unwrap();
}

/// How many keys the store holds under `prefix`.
async fn keys(db: &DB, prefix: Vec<u8>) -> usize {
    let txn = db.store().new_txn(true).await.unwrap();
    let mut iter = txn
        .iterator(IterOptions::new().with_prefix(prefix).with_keys_only(true))
        .await
        .unwrap();
    let mut count = 0;
    while iter.next().await.unwrap().is_some() {
        count += 1;
    }
    iter.close().await.unwrap();
    txn.discard();
    count
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.dagless")]
fn a_dagless_view_writes_no_blocks_positions_or_tree() {
    workers::block_on(async {
        let (db, _) = node(&names(40), "OnDemand").await;
        let blocks = keys(&db, b"b".to_vec()).await;
        let (db, view) = node(&names(40), "Dagless").await;
        db.refresh_views(CollectionSelector::default())
            .await
            .unwrap();
        let generation = serving(&db, &view).await;
        assert_eq!(kept_root(&db, &view, generation).await, PersistedRoot::None);
        assert_eq!(stored_nodes(&db).await, 0);
        assert_eq!(keys(&db, b"b".to_vec()).await, blocks, "no view block");
        let txn = db.new_txn(true).await.unwrap();
        let (headstore, datastore) = (txn.headstore().unwrap(), txn.datastore().unwrap());
        assert!(tree::served_tree(&headstore, view.root_id)
            .await
            .unwrap()
            .is_none());
        let mut positions = datastore
            .iterator(
                IterOptions::new()
                    .with_prefix(ViewPositionKey::generation_prefix(view.root_id, generation)),
            )
            .await
            .unwrap();
        assert!(positions.next().await.unwrap().is_none());
        positions.close().await.unwrap();
    })
    .unwrap();
}

#[test]
fn a_one_group_change_rewrites_one_path() {
    workers::block_on(async {
        let (db, view) = node(&names(300), "Materialized").await;
        let generation = serving(&db, &view).await;
        // A build writes a page per transaction, and each page replaces part
        // of the path the page before it wrote; the reclaim drops those first.
        reclaim(&db).await;
        let total = stored_nodes(&db).await;
        assert!(total >= 8, "a tree of several leaves: {total} nodes");

        let txn = db.new_txn(false).await.unwrap();
        let (headstore, datastore) = (txn.headstore().unwrap(), txn.datastore().unwrap());
        let mut iter = datastore
            .iterator(
                IterOptions::new()
                    .with_prefix(ViewPositionKey::generation_prefix(view.root_id, generation)),
            )
            .await
            .unwrap();
        let first = iter.next().await.unwrap().unwrap();
        let second = iter.next().await.unwrap().unwrap();
        iter.close().await.unwrap();
        drop(iter);
        let position = ViewPositionKey::parse(&first.key).unwrap();
        let item = Cid::try_from(first.value.as_ref()).unwrap();
        let other = Cid::try_from(second.value.as_ref()).unwrap();
        let mut edits = TreeEdits::new();
        serve_winner(
            &headstore,
            &datastore,
            view.root_id,
            generation,
            position.grouping_id,
            Some(&Served {
                head: item,
                items: vec![item],
            }),
            Some(&Served {
                head: other,
                items: vec![other],
            }),
            &mut edits,
        )
        .await
        .unwrap();
        let written = edits
            .apply(&headstore, view.root_id, generation)
            .await
            .unwrap();
        drop((headstore, datastore));
        txn.commit().await.unwrap();

        assert!(
            (1..=4).contains(&written),
            "one leaf, perhaps re-cut into two, and the nodes above it: {written} of {total}"
        );
        assert_eq!(stored_nodes(&db).await, total + written);
        assert_eq!(
            kept_root(&db, &view, generation).await,
            built_root(&db, &view, generation).await
        );
        assert_eq!(reclaim(&db).await, written, "the replaced path is dropped");
    })
    .unwrap();
}

#[test]
fn reclaim_keeps_a_kept_tree() {
    workers::block_on(async {
        let (db, _) = node(&names(100), "Materialized").await;
        assert!(stored_nodes(&db).await > 0);
        assert_eq!(reclaim(&db).await, 0, "every node of a kept tree is live");
    })
    .unwrap();
}

async fn patch(db: &Arc<DB>, path: &str, value: serde_json::Value) {
    db.patch_collection(
        &defra_core::RequestContext::ambient(),
        &json!([{"op": "replace", "path": path, "value": value}]).to_string(),
        None,
    )
    .await
    .unwrap();
}

/// The generation `view` serves once it is another than `before`.
async fn serves_after(db: &DB, view: &CollectionVersion, before: u64) -> u64 {
    for _ in 0..500 {
        let now = serving(db, view).await;
        if now != before {
            return now;
        }
        workers::sleep(std::time::Duration::from_millis(20))
            .unwrap()
            .await;
    }
    panic!("no build of the view completed");
}

/// Plain rows and view blocks are two forms of a generation, so a patch
/// between them builds a new one, and one to the storage it has builds none.
#[test]
#[mantra_macros::req_test("defra.view.settings.storage.change")]
fn patching_the_storage_builds_the_view_in_its_form() {
    workers::block_on(async {
        let (db, view) = node(&names(100), "Materialized").await;
        let first = serving(&db, &view).await;
        let root = kept_root(&db, &view, first).await;

        patch(&db, "/UserView/ViewStorage", json!("Dagless")).await;
        let rows = serves_after(&db, &view, first).await;
        assert_eq!(kept_root(&db, &view, rows).await, PersistedRoot::None);
        assert!(db.drain_view_sweep().await.unwrap() > 0);
        assert!(reclaim(&db).await > 0, "the tree goes with its generation");
        assert_eq!(stored_nodes(&db).await, 0);

        patch(&db, "/UserView/ViewStorage", json!("Materialized")).await;
        let blocks = serves_after(&db, &view, rows).await;
        assert_eq!(kept_root(&db, &view, blocks).await, root);
    })
    .unwrap();
}

/// A version's storage may change while it is inactive, which saves only the
/// value. Activated again, the view is built in the form it asks for.
#[test]
#[mantra_macros::req_test("defra.view.settings.storage.change")]
fn an_activated_version_is_built_in_its_form() {
    workers::block_on(async {
        let (db, view) = node(&[], "Dagless").await;
        let by_id = |field: &str| format!("/{}/{field}", view.version_id);
        for (storage, kept) in [
            ("Materialized", PersistedRoot::Kept(None)),
            ("Dagless", PersistedRoot::None),
        ] {
            let generation = serving(&db, &view).await;
            let before = kept_root(&db, &view, generation).await;
            patch(&db, &by_id("IsActive"), json!(false)).await;
            patch(&db, &by_id("ViewStorage"), json!(storage)).await;
            assert_eq!(serving(&db, &view).await, generation, "no build");
            assert_eq!(kept_root(&db, &view, generation).await, before);
            patch(&db, &by_id("IsActive"), json!(true)).await;
            let built = serves_after(&db, &view, generation).await;
            assert_eq!(kept_root(&db, &view, built).await, kept);
        }
    })
    .unwrap();
}

/// A build is asked for in one transaction and started in a later one. A
/// patch of the storage that lands in between decides whether it keeps a tree.
#[test]
#[mantra_macros::req_test("defra.view.settings.storage.change")]
fn a_build_starts_its_tree_under_the_storage_the_view_has_by_then() {
    workers::block_on(async {
        for (asked, now, kept) in [
            ("Materialized", "Dagless", PersistedRoot::None),
            ("Dagless", "Materialized", PersistedRoot::Kept(None)),
        ] {
            let (db, view) = node(&names(3), asked).await;
            patch(&db, "/UserView/ViewStorage", json!(now)).await;
            let generation = u64::MAX;
            let txn = db.new_txn(false).await.unwrap();
            tree::start_active(
                &txn.headstore().unwrap(),
                &txn.systemstore().unwrap(),
                &view,
                generation,
            )
            .await
            .unwrap();
            txn.commit().await.unwrap();
            assert_eq!(
                kept_root(&db, &view, generation).await,
                kept,
                "asked for under {asked}, started under {now}"
            );
        }
    })
    .unwrap();
}

#[test]
fn a_refresh_and_a_truncate_leave_one_kept_tree() {
    workers::block_on(async {
        let (db, view) = node(&names(20), "Materialized").await;
        let before = serving(&db, &view).await;
        let root = kept_root(&db, &view, before).await;
        db.refresh_views(CollectionSelector::default())
            .await
            .unwrap();
        let after = serving(&db, &view).await;
        assert_ne!(before, after);
        assert!(db.drain_view_sweep().await.unwrap() > 0);
        assert_eq!(kept_root(&db, &view, before).await, PersistedRoot::None);
        assert_eq!(
            kept_root(&db, &view, after).await,
            root,
            "the same positions"
        );

        db.truncate_collection_as(&defra_core::RequestContext::ambient(), "UserView", None)
            .await
            .unwrap();
        let truncated = serving(&db, &view).await;
        assert_eq!(kept_root(&db, &view, after).await, PersistedRoot::None);
        assert_eq!(
            kept_root(&db, &view, truncated).await,
            PersistedRoot::Kept(None),
            "a truncated view's tree is empty"
        );
        assert!(reclaim(&db).await > 0);
        assert_eq!(stored_nodes(&db).await, 0);
    })
    .unwrap();
}
