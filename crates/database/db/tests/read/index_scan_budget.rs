use std::{future::Future, sync::Arc};

use db::{DbDocFetcher, LensedAutoCommitFetcher, LensedDocFetcher, DB};
use document::NormalValue;
use query::planner::index_selection::{IndexScanParams, IndexScanType};

use super::index_selectivity::seeded_db;

type TestDb = DB;
type Fetcher = (&'static str, Box<dyn query::DocFetcher>);

async fn fetchers(db: &Arc<TestDb>) -> Vec<Fetcher> {
    vec![
        (
            "transaction",
            Box::new(DbDocFetcher::new(db.new_txn(true).await.unwrap())),
        ),
        (
            "lensed-autocommit",
            Box::new(LensedAutoCommitFetcher::new(db.clone())),
        ),
        (
            "lensed-transaction",
            Box::new(LensedDocFetcher::new(
                db.clone(),
                db.new_txn(true).await.unwrap(),
                db.lens_store().clone(),
            )),
        ),
    ]
}

#[test]
#[mantra_macros::req_test("defra.index.array.page")]
fn every_fetcher_pages_distinct_documents_not_array_entries() {
    use query::DocMutator;
    use storage::index::Bound;

    workers::block_on(async {
        let db = Arc::new(DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
        let sdl = r#"type User @index(name: "by_name", includes: [{field: "name"}, {field: "numbers"}]) {
            name: String
            numbers: [Int!]
        }"#;
        db.add_collection(&defra_core::RequestContext::ambient(), sdl)
            .await
            .unwrap();
        let schema = db.get_collection("User").unwrap().unwrap().schema_arc();
        let writer = db::AutoCommitMutator::new(db.clone());
        let mut ids = Vec::new();
        for (name, numbers) in [("A", vec![1, 2]), ("B", vec![3]), ("C", vec![4, 5])] {
            let mut doc = document::Document::new((*schema).clone());
            doc.set("name", NormalValue::String(name.into())).unwrap();
            doc.set("numbers", NormalValue::IntArray(numbers)).unwrap();
            ids.push(writer.create("User", doc).await.unwrap().doc_id.to_string());
        }
        for (name, fetcher) in fetchers(&db).await {
            for reverse in [false, true] {
                let first = if reverse { &ids[2] } else { &ids[0] };
                let expected = [first, &ids[1]];
                for scan_type in [
                    IndexScanType::PrefixScan {
                        prefix_values: vec![],
                        reverse,
                    },
                    IndexScanType::RangeScan {
                        prefix_values: vec![],
                        lower: Bound::Inclusive(NormalValue::String("A".into())),
                        upper: Bound::Unbounded,
                        reverse,
                    },
                ] {
                    let mut scan = IndexScanParams {
                        index_name: "by_name".into(),
                        scan_type,
                        limit: None,
                        offset: 0,
                        value_filter: None,
                        cursor_seek: None,
                    };
                    for (offset, limit, reads) in [(0, 2, 3), (1, 1, 3), (0, 1, 1), (0, 0, 0)] {
                        scan.limit = Some(limit);
                        scan.offset = offset;
                        let result = fetcher.get_by_index_scan("User", &scan).await.unwrap();
                        let page = &expected[offset as usize..(offset + limit) as usize];
                        assert!(result.doc_ids().iter().eq(page.iter().copied()), "{name} {scan:?}");
                        assert_eq!(result.raw_fetches(), reads, "{name} {scan:?}");
                    }
                }
            }
        }
    })
    .unwrap();
}

fn missing_values(count: usize) -> IndexScanType {
    IndexScanType::InScan {
        values: (0..count)
            .map(|value| NormalValue::String(format!("missing{value:03}")))
            .collect(),
        suffix_values: vec![],
    }
}

fn params(scan_type: IndexScanType) -> IndexScanParams {
    IndexScanParams {
        index_name: "Events_hour_ASC".into(),
        scan_type,
        limit: None,
        offset: 0,
        value_filter: None,
        cursor_seek: None,
    }
}

#[test]
fn missing_in_values_yield_in_every_fetcher() {
    workers::block_on(async {
        let (db, _store) = seeded_db().await;
        let params = params(missing_values(200));
        for (name, fetcher) in fetchers(&db).await {
            {
                let mut scan = std::pin::pin!(fetcher.get_by_index_scan("Events", &params));
                assert!(futures::poll!(scan.as_mut()).is_pending(), "{name}");
            }
            let result = fetcher.get_by_index_scan("Events", &params).await.unwrap();
            assert!(result.doc_ids().is_empty(), "{name}");
            assert_eq!(result.raw_fetches(), 0, "{name}");
        }
    })
    .unwrap();
}

#[test]
fn nested_index_branches_share_one_poll_budget_in_every_fetcher() {
    workers::block_on(async {
        let (db, store) = seeded_db().await;
        for depth in 1..=3 {
            let mut scan_type = missing_values(31);
            for _ in 0..depth {
                scan_type = IndexScanType::OrScan {
                    branches: vec![scan_type; 4],
                };
            }
            let params = params(scan_type);
            for (name, fetcher) in fetchers(&db).await {
                store.take_scan_prefixes();
                let mut scan = std::pin::pin!(fetcher.get_by_index_scan("Events", &params));
                let mut polls = 0;
                let mut max_scans = 0;
                let result = futures::future::poll_fn(|cx| {
                    polls += 1;
                    let result = scan.as_mut().poll(cx);
                    let scans = store.take_scan_prefixes().len();
                    max_scans = max_scans.max(scans);
                    assert!(
                        scans <= 65,
                        "{name}, depth {depth}: {scans} scans in one poll"
                    );
                    result
                })
                .await
                .unwrap();
                assert!(polls > 1, "{name}, depth {depth}");
                assert!(result.doc_ids().is_empty(), "{name}, depth {depth}");
                assert_eq!(result.raw_fetches(), 0, "{name}, depth {depth}");
                eprintln!("{name}: depth={depth}, polls={polls}, max_scans={max_scans}");
            }
        }
    })
    .unwrap();
}
