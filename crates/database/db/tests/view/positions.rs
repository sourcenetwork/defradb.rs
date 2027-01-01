//! A Single view is served from its position keys (`ViewGroupState`, Output
//! order in #3647): a build writes one position per output and an entry
//! count, no cache rows, and a read walks the positions in key order, a
//! group's outputs together by output index, groups by grouping ID.

use std::sync::Arc;

use cid::Cid;
use db::{AutoCommitMutator, CollectionSelector, DB};
use defra_core::doc_id::ParsedDocId;
use defra_core::view_block::{GroupKey, GroupingId, ReadHeads};
use document::Document;
use query::fetcher::ViewCacheStream;
use query::mutator::DocMutator;
use schema::CollectionVersion;
use serde_json::{json, Value};
use storage::corekv::IterOptions;
use storage::keys::datastore::ViewCacheKey;
use storage::keys::view::ViewPositionKey;
use storage::RegolithStore;
use views::generation::Generation;
use views::single::SourceGroup;

const USERS: &str = "type Users { name: String }";

/// A node holding `names` as users, created in that order, and a Single
/// view over their names; with each user's docID.
async fn node(names: &[&str]) -> (Arc<DB>, CollectionVersion, Vec<String>) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), USERS)
        .await
        .unwrap();
    let schema = query::parse_sdl(USERS).unwrap().remove(0);
    let mutator = AutoCommitMutator::new(Arc::clone(&db));
    let mut ids = Vec::new();
    for name in names {
        let mut doc = Document::new(schema.clone());
        doc.set("name", *name).unwrap();
        let created = mutator.create("Users", doc).await.unwrap().document;
        ids.push(created.id().unwrap().to_string());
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
    (db, view, ids)
}

/// The grouping ID of the Single group of the document `doc_id`.
fn grouping_id(doc_id: &str) -> GroupingId {
    let doc = *ParsedDocId::from_string(doc_id).unwrap().uuid().as_bytes();
    GroupKey::Source(doc).grouping_id()
}

/// Every row the view serves, as JSON, in read order.
async fn served(db: &DB, view: &CollectionVersion) -> Vec<Value> {
    let txn = db.new_txn(true).await.unwrap();
    let mut stream = views::CacheStream::open(
        &txn.headstore().unwrap(),
        &txn.datastore().unwrap(),
        view.root_id,
    )
    .await
    .unwrap();
    let mut rows = Vec::new();
    loop {
        let page = stream
            .next_page(
                query::fetcher::VIEW_CACHE_PAGE_MAX_ITEMS,
                query::fetcher::VIEW_CACHE_PAGE_MAX_BYTES,
            )
            .await
            .unwrap();
        rows.extend(
            page.items
                .into_iter()
                .map(|item| item.row.into_json().unwrap()),
        );
        if page.exhausted {
            break;
        }
    }
    stream.close().await.unwrap();
    rows
}

/// How many keys of the serving generation start with `prefix`.
async fn keys_under(db: &DB, prefix: Vec<u8>) -> usize {
    let txn = db.new_txn(true).await.unwrap();
    let mut iter = txn
        .datastore()
        .unwrap()
        .iterator(IterOptions::new().with_prefix(prefix).with_keys_only(true))
        .await
        .unwrap();
    let mut count = 0;
    while iter.next().await.unwrap().is_some() {
        count += 1;
    }
    iter.close().await.unwrap();
    count
}

async fn serving(db: &DB, view: &CollectionVersion) -> u64 {
    let txn = db.new_txn(true).await.unwrap();
    views::generation::serving_generation(&txn.headstore().unwrap(), view.root_id)
        .await
        .unwrap()
        .expect("the view serves a generation")
}

async fn entry_count(db: &DB, view: &CollectionVersion, generation: u64) -> i64 {
    let txn = db.new_txn(true).await.unwrap();
    views::single::entry_count(&txn.headstore().unwrap(), view.root_id, generation)
        .await
        .unwrap()
}

/// The names `ids` hold, in grouping ID order.
fn by_grouping_id(names: &[&str], ids: &[String]) -> Vec<Value> {
    let mut pairs: Vec<_> = names.iter().zip(ids).collect();
    pairs.sort_by_key(|(_, id)| grouping_id(id));
    pairs
        .into_iter()
        .map(|(name, _)| json!({ "name": name }))
        .collect()
}

#[test]
fn a_single_view_is_served_from_position_keys_in_grouping_id_order() {
    workers::block_on(async {
        let names = ["Ann", "Bob", "Cid", "Dee", "Eve"];
        let (db, view, ids) = node(&names).await;
        let generation = serving(&db, &view).await;
        assert_eq!(
            keys_under(
                &db,
                ViewCacheKey::generation_prefix(view.root_id, generation)
            )
            .await,
            0,
            "a Single view writes no cache rows"
        );
        assert_eq!(
            keys_under(
                &db,
                ViewPositionKey::generation_prefix(view.root_id, generation)
            )
            .await,
            names.len()
        );
        assert_eq!(entry_count(&db, &view, generation).await, 5);
        assert_eq!(served(&db, &view).await, by_grouping_id(&names, &ids));
    })
    .unwrap();
}

#[test]
fn two_nodes_serve_the_same_order_whatever_order_the_writes_came_in() {
    workers::block_on(async {
        let names = ["Ann", "Bob", "Cid", "Dee", "Eve"];
        let mut reversed = names;
        reversed.reverse();
        let (first, first_view, _) = node(&names).await;
        let (second, second_view, _) = node(&reversed).await;
        let order = served(&first, &first_view).await;
        assert_eq!(served(&second, &second_view).await, order);
        assert_eq!(served(&first, &first_view).await, order, "every read");
    })
    .unwrap();
}

#[test]
fn a_refresh_replaces_the_served_positions() {
    workers::block_on(async {
        let (db, view, ids) = node(&["Ann", "Bob"]).await;
        let before = serving(&db, &view).await;
        db.refresh_views(CollectionSelector::default())
            .await
            .unwrap();
        let after = serving(&db, &view).await;
        assert_ne!(before, after);
        assert!(db.drain_view_sweep().await.unwrap() > 0);
        assert_eq!(
            keys_under(
                &db,
                ViewPositionKey::generation_prefix(view.root_id, before)
            )
            .await,
            0,
            "the replaced generation's positions are removed"
        );
        assert_eq!(entry_count(&db, &view, before).await, 0);
        assert_eq!(entry_count(&db, &view, after).await, 2);
        assert_eq!(
            served(&db, &view).await,
            by_grouping_id(&["Ann", "Bob"], &ids)
        );
    })
    .unwrap();
}

#[test]
fn a_group_reads_in_output_order_and_an_empty_version_reads_nothing() {
    workers::block_on(async {
        let (db, view, ids) = node(&["Ann", "Bob"]).await;
        let heads = ReadHeads {
            fields: [("name".to_string(), Vec::<Cid>::new())].into(),
        };
        let rows = |values: &[Value]| -> Vec<Vec<u8>> {
            values
                .iter()
                .map(|value| serde_json::to_vec(value).unwrap())
                .collect()
        };
        let outputs = [
            json!({"name": "c"}),
            json!({"name": "a"}),
            json!({"name": "b"}),
        ];
        let groups = vec![
            SourceGroup::new(ids[0].clone(), heads.clone(), rows(&outputs)).unwrap(),
            SourceGroup::new(ids[1].clone(), heads, Vec::new()).unwrap(),
        ];
        let generation = 1_000_000;
        let txn = db.new_txn(false).await.unwrap();
        views::replace_single_groups(
            &txn.headstore().unwrap(),
            &txn.datastore().unwrap(),
            view.root_id,
            &view.name,
            Generation {
                id: generation,
                version_id: view.version_id.clone(),
                role: views::role::ViewRole::Maintains,
                sources: Vec::new(),
            },
            view.view_storage,
            &groups,
        )
        .await
        .unwrap();
        txn.commit().await.unwrap();

        assert_eq!(serving(&db, &view).await, generation);
        assert_eq!(
            served(&db, &view).await,
            outputs.to_vec(),
            "a group's outputs in the order its lens wrote them"
        );
        assert_eq!(
            entry_count(&db, &view, generation).await,
            4,
            "three outputs and the empty version's marker"
        );
    })
    .unwrap();
}
