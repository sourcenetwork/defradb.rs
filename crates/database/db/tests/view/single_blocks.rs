//! A Single view's build writes view blocks: a group per source document,
//! its header and items, and its group head key; a rebuild under the same
//! definition writes a version only for a group whose members changed, and
//! that version follows the group's current head (`ViewGroupState`).

use std::sync::Arc;

use cid::Cid;
use db::{AutoCommitMutator, CollectionSelector, DB};
use defra_core::view_block::{GroupHeader, ViewItem};
use document::Document;
use query::mutator::DocMutator;
use schema::CollectionVersion;
use storage::corekv::IterOptions;
use storage::keys::view::{ViewGroupHeadKey, ViewPositionKey};
use storage::merge::head_set::Set;
use storage::RegolithStore;
use views::tree::PersistedRoot;

const USERS: &str = "type Users { name: String age: Int }";

/// A node holding `names` as users and a Single view over their names.
async fn node(names: &[&str]) -> (Arc<DB>, CollectionVersion, Vec<Document>) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), USERS)
        .await
        .unwrap();
    let schema = query::parse_sdl(USERS).unwrap().remove(0);
    let mutator = AutoCommitMutator::new(Arc::clone(&db));
    let mut docs = Vec::new();
    for name in names {
        let mut doc = Document::new(schema.clone());
        doc.set("name", *name).unwrap();
        docs.push(mutator.create("Users", doc).await.unwrap().document);
    }
    let view = db::DbTransactionRegistry::new(Arc::clone(&db))
        .add_view(
            &defra_core::RequestContext::ambient(),
            "Users { name }",
            "type UserView @storage(mode: Materialized) { name: String }",
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap()
        .remove(0);
    (db, view, docs)
}

/// Every group head of the generation the view serves, each the group's
/// head CIDs with their priorities, in key order.
async fn group_heads(db: &DB, view: &CollectionVersion) -> Vec<Vec<(Cid, u64)>> {
    let txn = db.new_txn(true).await.unwrap();
    let headstore = txn.headstore().unwrap();
    let generation = views::generation::serving_generation(&headstore, view.root_id)
        .await
        .unwrap()
        .expect("the view serves a generation");
    let prefix = ViewGroupHeadKey::generation_prefix(view.root_id, generation);
    let mut iter = headstore
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .unwrap();
    let mut groups = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        let set = Set::read(&pair.value).unwrap();
        groups.push(
            set.live()
                .map(|(name, priority)| (Cid::try_from(name).unwrap(), priority))
                .collect(),
        );
    }
    iter.close().await.unwrap();
    groups
}

/// The view item every position of the serving generation names, with its
/// grouping ID and output index, in key order.
async fn item_cids(db: &DB, view: &CollectionVersion) -> Vec<([u8; 32], u32, Cid)> {
    let txn = db.new_txn(true).await.unwrap();
    let generation = views::generation::serving_generation(&txn.headstore().unwrap(), view.root_id)
        .await
        .unwrap()
        .expect("the view serves a generation");
    let prefix = ViewPositionKey::generation_prefix(view.root_id, generation);
    let mut iter = txn
        .datastore()
        .unwrap()
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .unwrap();
    let mut items = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        let key = ViewPositionKey::parse(&pair.key).unwrap();
        let item = Cid::try_from(&pair.value[..]).unwrap();
        items.push((key.grouping_id.0, key.output_index, item));
    }
    iter.close().await.unwrap();
    items
}

/// The view-level tree root the serving generation keeps.
async fn tree_root(db: &DB, view: &CollectionVersion) -> PersistedRoot {
    let txn = db.new_txn(true).await.unwrap();
    let headstore = txn.headstore().unwrap();
    let generation = views::generation::serving_generation(&headstore, view.root_id)
        .await
        .unwrap()
        .expect("the view serves a generation");
    views::tree::persisted_root(&headstore, view.root_id, generation)
        .await
        .unwrap()
}

async fn header(db: &DB, cid: &Cid) -> GroupHeader {
    let txn = db.new_txn(true).await.unwrap();
    let bytes = txn
        .blockstore()
        .unwrap()
        .get(&cid.to_bytes())
        .await
        .unwrap()
        .expect("the header is stored");
    GroupHeader::accept(&bytes).unwrap()
}

#[test]
fn a_build_writes_a_root_version_per_source_document() {
    workers::block_on(async {
        let (db, view, _) = node(&["Ann", "Bob"]).await;
        let groups = group_heads(&db, &view).await;
        assert_eq!(groups.len(), 2, "one group per source document");
        for heads in groups {
            let [(cid, priority)] = heads[..] else {
                panic!("one head per group: {heads:?}");
            };
            assert_eq!(priority, 1);
            let header = header(&db, &cid).await;
            assert!(header.parents.is_empty(), "a first build writes roots");
            assert_eq!(header.count, 1);
            assert_eq!(header.view.to_string(), view.version_id);
            assert!(header.root.is_some());
        }
    })
    .unwrap();
}

#[test]
fn a_view_item_holds_its_output_and_names_its_header() {
    workers::block_on(async {
        let (db, view, _) = node(&["Ann"]).await;
        let [(cid, _)] = group_heads(&db, &view).await.remove(0)[..] else {
            panic!("one head");
        };
        let txn = db.new_txn(true).await.unwrap();
        let blockstore = txn.blockstore().unwrap();
        let mut iter = blockstore.iterator(IterOptions::new()).await.unwrap();
        let mut items = Vec::new();
        while let Some(pair) = iter.next().await.unwrap() {
            if let Ok(item) = ViewItem::accept(&pair.value) {
                items.push(item);
            }
        }
        iter.close().await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].group, cid);
        assert_eq!(items[0].index, 0);
        assert_eq!(
            items[0].output.to_json().unwrap(),
            serde_json::json!({"name": "Ann"})
        );
    })
    .unwrap();
}

/// The build reads each node's users in the order they were written there, and
/// still writes the same headers, view items and view-level tree.
#[test]
#[mantra_macros::req_test("defra.view.order.lens_input")]
fn two_nodes_with_the_same_sources_write_the_same_view_blocks() {
    workers::block_on(async {
        let names = ["Ann", "Bob", "Cid", "Dee", "Eve", "Fay"];
        let mut reversed = names;
        reversed.reverse();
        let (first, view, _) = node(&names).await;
        let (second, other, _) = node(&reversed).await;
        assert_eq!(view.version_id, other.version_id);
        let headers = group_heads(&first, &view).await;
        assert_eq!(headers.len(), names.len());
        assert_eq!(headers, group_heads(&second, &other).await);
        let items = item_cids(&first, &view).await;
        assert_eq!(items.len(), names.len());
        assert_eq!(items, item_cids(&second, &other).await);
        let root = tree_root(&first, &view).await;
        assert!(matches!(root, PersistedRoot::Kept(Some(_))));
        assert_eq!(root, tree_root(&second, &other).await);
    })
    .unwrap();
}

#[test]
fn a_rebuild_writes_a_version_only_for_a_group_that_changed() {
    workers::block_on(async {
        let (db, view, docs) = node(&["Ann", "Bob"]).await;
        let before = group_heads(&db, &view).await;

        db.refresh_views(CollectionSelector::default())
            .await
            .unwrap();
        assert_eq!(
            group_heads(&db, &view).await,
            before,
            "nothing changed: every group keeps its head"
        );

        let mut renamed = docs[0].clone();
        renamed.set("name", "Anna").unwrap();
        AutoCommitMutator::new(Arc::clone(&db))
            .update("Users", renamed, ["name".to_string()].into_iter().collect())
            .await
            .unwrap();
        let mut aged = docs[1].clone();
        aged.set("age", 40i64).unwrap();
        AutoCommitMutator::new(Arc::clone(&db))
            .update("Users", aged, ["age".to_string()].into_iter().collect())
            .await
            .unwrap();
        db.refresh_views(CollectionSelector::default())
            .await
            .unwrap();

        let after = group_heads(&db, &view).await;
        assert_eq!(after.len(), 2);
        let kept: Vec<_> = after
            .iter()
            .filter(|heads| before.contains(heads))
            .collect();
        assert_eq!(
            kept.len(),
            1,
            "an edit to a field the view does not read writes nothing"
        );
        let changed = after
            .iter()
            .find(|heads| !before.contains(heads))
            .expect("the renamed document's group changed");
        let [(cid, priority)] = changed[..] else {
            panic!("one head: {changed:?}");
        };
        assert_eq!(priority, 2);
        let header = header(&db, &cid).await;
        assert_eq!(header.parents.len(), 1);
        assert!(
            before.iter().any(|heads| heads[0].0 == header.parents[0]),
            "the new version follows the group's previous head"
        );
    })
    .unwrap();
}
