//! `index_entries_outside` lists the stored documents a caller was not given.

use std::future::{poll_fn, Future};
use std::sync::Arc;

use crate::common::counting_store::CountingStore;
use crate::common::schema::parsed;
use db::{AutoCommitMutator, DbDocFetcher, LensedAutoCommitFetcher, LensedDocFetcher, DB};
use defra_core::Action;
use document::{Document, NormalValue};
use query::runner::DocFetcher;
use query::DocMutator;
use rapidhash::RapidHashSet;
use storage::RegolithStore;

const SDL: &str = r#"type Notes { name: String @index(name: "by_name") }"#;

type Store = CountingStore<RegolithStore>;
type Db = (Arc<DB>, Arc<Store>);

async fn notes(count: usize) -> Db {
    let store = Arc::new(CountingStore::new(RegolithStore::in_memory().unwrap()));
    let db = Arc::new(DB::from_arc(Arc::clone(&store)).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let schema = parsed(SDL);
    let docs = (0..count)
        .map(|i| {
            let mut doc = Document::new(schema.clone());
            let name = NormalValue::String(format!("note {i:05}"));
            doc.set("name", name).unwrap();
            doc
        })
        .collect();
    AutoCommitMutator::new(db.clone())
        .create_many("Notes", docs)
        .await
        .unwrap();
    (db, store)
}

async fn fetchers(db: &Arc<DB>) -> [Box<dyn DocFetcher>; 3] {
    let lenses = db.lens_store().clone();
    [
        Box::new(LensedAutoCommitFetcher::new(db.clone())),
        Box::new(DbDocFetcher::new(db.new_txn(true).await.unwrap())),
        Box::new(LensedDocFetcher::new(
            db.clone(),
            db.new_txn(true).await.unwrap(),
            lenses,
        )),
    ]
}

async fn outside(
    fetcher: &dyn DocFetcher,
    known: &RapidHashSet<u64>,
    limit: usize,
) -> Option<Vec<u64>> {
    fetcher
        .index_entries_outside("Notes", "by_name", known, limit)
        .await
        .unwrap()
        .map(|entries| entries.iter().map(|entry| entry.doc_short_id).collect())
}

#[test]
fn only_documents_outside_the_known_ones_are_listed_up_to_the_limit() {
    workers::block_on(async {
        let (db, store) = notes(10).await;
        for fetcher in fetchers(&db).await {
            let none = RapidHashSet::default();
            let all = outside(&*fetcher, &none, 100).await.unwrap();
            assert_eq!(all.len(), 10);
            let known: RapidHashSet<u64> = all[..7].iter().copied().collect();
            assert_eq!(outside(&*fetcher, &known, 100).await.unwrap(), all[7..]);
            let before = store.keys_read();
            assert_eq!(outside(&*fetcher, &none, 2).await.unwrap(), all[..2]);
            // No entry past the limit is read.
            assert!(store.keys_read() - before < 10);
        }
    })
    .unwrap()
}

#[test]
fn a_long_list_lets_other_tasks_run() {
    workers::block_on(async {
        let (db, _store) = notes(1200).await;
        for fetcher in fetchers(&db).await {
            let known = outside(&*fetcher, &RapidHashSet::default(), 2000).await;
            let known: RapidHashSet<u64> = known.unwrap().into_iter().collect();
            let mut scan = Box::pin(outside(&*fetcher, &known, 1));
            let mut turns = 0;
            let found = poll_fn(|cx| {
                let polled = scan.as_mut().poll(cx);
                turns += usize::from(polled.is_pending());
                polled
            })
            .await;
            assert_eq!(found, Some(Vec::new()));
            assert!(turns >= 4, "{turns} turns for 1200 entries");
        }
    })
    .unwrap()
}

#[test]
fn an_index_still_being_built_lists_nothing() {
    workers::block_on(async {
        let (db, _store) = notes(3).await;
        let collection = db.require_collection("Notes").unwrap();
        let schema = collection.schema();
        let index = schema.indexes[0].id.to_string();
        let txn = db.new_txn(false).await.unwrap();
        drop(
            db.stage_action(
                &txn.systemstore().unwrap(),
                &schema.collection_id,
                Action::BACKFILL_INDEX,
                &index,
            )
            .await
            .unwrap(),
        );
        txn.commit().await.unwrap();
        // The action is only staged here, so the fetcher that reads the node's
        // own copy of the statuses does not see it.
        let [_, read, lensed] = fetchers(&db).await;
        for fetcher in [read, lensed] {
            let found = outside(&*fetcher, &RapidHashSet::default(), 100).await;
            assert_eq!(found, None);
        }
    })
    .unwrap()
}
