use std::{future::Future, sync::Arc};

use db::{DbDocFetcher, LensedAutoCommitFetcher, LensedDocFetcher, DB};
use document::NormalValue;
use query::planner::index_selection::{IndexScanParams, IndexScanType};
use storage::RegolithStore;

use super::index_selectivity::seeded_db;
use crate::common::counting_store::CountingStore;

type TestDb = DB<CountingStore<RegolithStore>>;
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
        let db = seeded_db().await;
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
        let db = seeded_db().await;
        for depth in 1..=3 {
            let mut scan_type = missing_values(31);
            for _ in 0..depth {
                scan_type = IndexScanType::OrScan {
                    branches: vec![scan_type; 4],
                };
            }
            let params = params(scan_type);
            for (name, fetcher) in fetchers(&db).await {
                db.store().take_scan_prefixes();
                let mut scan = std::pin::pin!(fetcher.get_by_index_scan("Events", &params));
                let mut polls = 0;
                let mut max_scans = 0;
                let result = futures::future::poll_fn(|cx| {
                    polls += 1;
                    let result = scan.as_mut().poll(cx);
                    let scans = db.store().take_scan_prefixes().len();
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
