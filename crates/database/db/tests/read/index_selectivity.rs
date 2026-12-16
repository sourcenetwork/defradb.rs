//! A filter naming several indexed fields must scan the most selective index.
//!
//! Every document here shares one `market`, whose index is declared first,
//! while each `hour` value matches a handful. Scored by filter shape alone,
//! the two equality conditions tie and the declaration order picks `market`,
//! so the query assembles the whole collection to return ten documents.
//! [`CountingStore`] counts point lookups below the fetcher, which is where
//! document assembly shows up.

use crate::common::counting_store::CountingStore;
use crate::common::schema::parsed;
use db::AutoCommitMutator;
use db::DbDocFetcher;
use db::LensedAutoCommitFetcher;
use db::DB;
use document::Document;
use document::NormalValue;
use query::DocMutator;
use query::QueryExecutor;
use query::QueryRequest;
use schema::CollectionVersion;
use std::sync::Arc;
use storage::RegolithStore;

const COLLECTION_SIZE: usize = 2000;
const HOURS: usize = 200;
const PER_HOUR: usize = COLLECTION_SIZE / HOURS;

/// Events, indexed on `market` then `hour`: on a shape-score tie, declaration
/// order decides. `fields` are added after `seq`.
fn events_sdl(fields: &str) -> String {
    format!(
        r#"type Events {{
            market: String @index(name: "Events_market_ASC")
            hour: String @index(name: "Events_hour_ASC")
            seq: Int
            {fields}
        }}"#
    )
}

fn schema() -> CollectionVersion {
    parsed(&events_sdl(""))
}

pub(super) async fn seeded_db() -> (Arc<DB>, Arc<CountingStore<RegolithStore>>) {
    let store = Arc::new(CountingStore::new(RegolithStore::in_memory().unwrap()));
    let db = Arc::new(DB::from_arc(Arc::clone(&store)).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), &events_sdl(""))
        .await
        .unwrap();
    let docs = (0..COLLECTION_SIZE)
        .map(|i| {
            let mut doc = Document::new(schema());
            doc.set("market", NormalValue::String("zcat".to_string()))
                .unwrap();
            doc.set("hour", NormalValue::String(format!("h{:03}", i % HOURS)))
                .unwrap();
            // Document IDs are content-addressed; `seq` keeps each one distinct.
            doc.set("seq", NormalValue::Int(i as i64)).unwrap();
            doc
        })
        .collect();
    AutoCommitMutator::new(db.clone())
        .create_many("Events", docs)
        .await
        .unwrap();
    (db, store)
}

async fn point_gets_for(db: &Arc<DB>, store: &CountingStore<RegolithStore>, filter: &str) -> usize {
    let runner = query::QueryRunner::with_provider(
        LensedAutoCommitFetcher::new(db.clone()),
        db::DbCollectionProvider::new_arc(db.clone()),
    );
    let before = store.point_gets();
    let response = runner
        .execute(QueryRequest::new(format!(
            "query {{ Events(filter: {filter}) {{ hour }} }}"
        )))
        .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let rows = response.data.as_ref().unwrap()["Events"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        rows.len(),
        PER_HOUR,
        "{filter} must match one hour's documents"
    );
    assert!(rows.iter().all(|row| row["hour"] == "h007"));
    store.point_gets() - before
}

#[test]
fn equality_on_a_shared_field_does_not_outrank_a_selective_index() {
    workers::block_on(async {
        let (db, store) = seeded_db().await;
        let gets = point_gets_for(
            &db,
            &store,
            r#"{market: {_eq: "zcat"}, hour: {_eq: "h007"}}"#,
        )
        .await;
        assert!(
            gets <= PER_HOUR * 8,
            "a filter matching {PER_HOUR} of {COLLECTION_SIZE} documents performed {gets} point \
         lookups (observed: 63 scanning the hour index, 12003 scanning the market index); the \
         hour index must be scanned, not the market index every document shares"
        );
    })
    .unwrap()
}

#[test]
fn a_range_on_a_selective_field_outranks_equality_on_a_shared_field() {
    workers::block_on(async {
        let (db, store) = seeded_db().await;
        let gets = point_gets_for(
            &db,
            &store,
            r#"{market: {_eq: "zcat"}, hour: {_ge: "h007", _le: "h007"}}"#,
        )
        .await;
        assert!(
            gets <= PER_HOUR * 8,
            "a range matching {PER_HOUR} of {COLLECTION_SIZE} documents performed {gets} point \
         lookups (observed: 63 scanning the hour index, 12003 scanning the market index); the \
         hour index must be scanned, not the market index every document shares"
        );
    })
    .unwrap()
}

#[test]
fn exclusive_range_estimate_skips_duplicate_boundary_keys() {
    workers::block_on(async {
        use query::planner::index_selection::{IndexScanParams, IndexScanType};
        use query::DocFetcher;
        use storage::index::Bound;
        let (db, store) = seeded_db().await;
        let fetcher = LensedAutoCommitFetcher::new(db.clone());
        let params = IndexScanParams {
            index_name: "Events_market_ASC".into(),
            scan_type: IndexScanType::RangeScan {
                prefix_values: vec![],
                lower: Bound::Exclusive(NormalValue::String("zcat".into())),
                upper: Bound::Unbounded,
                reverse: false,
            },
            limit: None,
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };
        let before = store.keys_read();
        let count = fetcher
            .estimate_index_scan("Events", &params, 1)
            .await
            .unwrap();
        let reads = store.keys_read() - before;
        assert_eq!(count, Some(0));
        assert!(reads <= 1, "cap=1 read {reads} index keys");
    })
    .unwrap()
}

#[test]
fn estimation_skips_vector_indexes() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let sdl = events_sdl(
            r#"embedding: [Float!] @index(name: "Events_embedding_ASC", vector: {dimensions: 4, hnsw: {metric: COSINE}})"#,
        );
        let version = parsed(&sdl);
        let selects = query::query_parse::parse_query(
        r#"{ Events(filter: {market: {_eq: "zcat"}, embedding: {_any: {_gt: 0.0}}}) { market } }"#,
    )
    .unwrap();
        let selected = query::planner::index_selection::select_best_index(
            selects[0].filter.as_ref().unwrap(),
            &version.indexes,
        )
        .unwrap();
        assert_eq!(selected.name, "Events_market_ASC");
        db.add_collection(&defra_core::RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let runner = query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            db::DbCollectionProvider::new_arc(db.clone()),
        );
        let response = runner.execute(QueryRequest::new(
        r#"{ Events(filter: {market: {_eq: "zcat"}, embedding: {_any: {_gt: 0.0}}}) { market } }"#,
    )).await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
    })
    .unwrap()
}

#[test]
fn estimation_work_shrinks_after_a_selective_candidate() {
    workers::block_on(async {
        use query::planner::index_selection::{
            estimate_filter_indexes, select_best_index_with_estimates, ESTIMATE_CAP,
        };
        let (db, store) = seeded_db().await;
        let fetcher = LensedAutoCommitFetcher::new(db.clone());
        let mut collection = schema();
        // Put the selective equality first so it establishes the competing budget.
        collection.indexes.reverse();
        for (filter, max_keys, winner) in [
            (
                r#"{market: {_eq: "zcat"}, hour: {_eq: "h007"}}"#,
                PER_HOUR * 2 + 1,
                Some("Events_hour_ASC"),
            ),
            (
                r#"{market: {_eq: "zcat"}, hour: {_eq: "missing"}}"#,
                1,
                Some("Events_hour_ASC"),
            ),
            (r#"{hour: {_eq: "h007"}}"#, 0, None),
            (
                r#"{market: {_eq: "zcat"}, hour: {_ge: "h000"}}"#,
                // Each broad candidate pays the initial 32-entry probe and the fallback.
                (ESTIMATE_CAP as usize + 32) * 2,
                Some("Events_market_ASC"),
            ),
        ] {
            let selects = query::query_parse::parse_query(&format!(
                "{{ Events(filter: {filter}) {{ hour }} }}"
            ))
            .unwrap();
            let filter = selects[0].filter.as_ref().unwrap();
            let before = store.keys_read();
            let counts = estimate_filter_indexes(&fetcher, &collection, filter)
                .await
                .unwrap();
            let keys = store.keys_read() - before;
            assert!(
                keys <= max_keys,
                "estimate read {keys} keys, budget {max_keys}"
            );
            if let Some(winner) = winner {
                assert_eq!(
                    select_best_index_with_estimates(filter, &collection.indexes, &counts)
                        .unwrap()
                        .name,
                    winner
                );
            } else {
                assert!(counts.is_empty(), "one candidate needs no estimates");
            }
            eprintln!("estimate keys: {keys} (budget {max_keys})");
        }
    })
    .unwrap()
}

#[test]
fn empty_in_probes_share_the_estimation_budget() {
    workers::block_on(async {
        use query::planner::index_selection::{IndexScanParams, IndexScanType};
        use query::DocFetcher;
        let store = Arc::new(CountingStore::new(RegolithStore::in_memory().unwrap()));
        let db = Arc::new(DB::from_arc(Arc::clone(&store)).unwrap());
        let sdl = r#"type Events {
            market: String @index(name: "Events_market_ASC")
            hour: String @index(name: "Events_hour_ASC")
            seq: Int @index(name: "Events_seq_ASC", unique: true)
        }"#;
        db.add_collection(&defra_core::RequestContext::ambient(), sdl)
            .await
            .unwrap();
        let fetcher = LensedAutoCommitFetcher::new(db.clone());
        let mut params = IndexScanParams {
            index_name: "Events_seq_ASC".into(),
            scan_type: IndexScanType::InScan {
                values: (0..2000).map(NormalValue::Int).collect(),
                suffix_values: vec![],
            },
            limit: None,
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };
        for cap in [0, 1, 10] {
            let before = store.point_gets();
            let count = fetcher
                .estimate_index_scan("Events", &params, cap)
                .await
                .unwrap();
            let gets = store.point_gets() - before;
            assert_eq!(count, Some(cap));
            assert!(gets <= cap as usize + 3, "cap={cap} performed {gets} reads");
        }
        // The budget must also be shared by nested branches, not reset per branch.
        params.scan_type = IndexScanType::OrScan {
            branches: vec![
                IndexScanType::InScan {
                    values: vec![NormalValue::Int(0), NormalValue::Int(1)],
                    suffix_values: vec![],
                };
                1000
            ],
        };
        let before = store.point_gets();
        assert_eq!(
            fetcher
                .estimate_index_scan("Events", &params, 10)
                .await
                .unwrap(),
            Some(10)
        );
        assert!(store.point_gets() - before <= 13);
    })
    .unwrap()
}

/// `_in` values share one scan budget instead of starting a fresh slice for
/// every value.
#[test]
fn an_in_scan_yields_across_its_values() {
    workers::block_on(async {
        use query::planner::index_selection::{IndexScanParams, IndexScanType};
        use query::DocFetcher;
        let (db, _store) = seeded_db().await;
        let fetcher = DbDocFetcher::new(db.new_txn(true).await.unwrap());
        let params = IndexScanParams {
            index_name: "Events_hour_ASC".into(),
            scan_type: IndexScanType::InScan {
                values: (0..HOURS)
                    .map(|hour| NormalValue::String(format!("missing{hour:03}")))
                    .collect(),
                suffix_values: vec![],
            },
            limit: None,
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };
        {
            let mut scan = std::pin::pin!(fetcher.get_by_index_scan("Events", &params));
            assert!(futures::poll!(scan.as_mut()).is_pending());
        }
        fetcher.take_txn().await.unwrap().discard().unwrap();
    })
    .unwrap()
}

/// Small `_or` branches also spend one shared budget as they are combined.
#[test]
fn an_or_scan_yields_across_its_branches() {
    workers::block_on(async {
        use query::planner::index_selection::{IndexScanParams, IndexScanType};
        use query::DocFetcher;
        let (db, _store) = seeded_db().await;
        let fetcher = DbDocFetcher::new(db.new_txn(true).await.unwrap());
        let params = IndexScanParams {
            index_name: "Events_hour_ASC".into(),
            scan_type: IndexScanType::OrScan {
                branches: (0..HOURS)
                    .map(|hour| IndexScanType::InScan {
                        values: vec![NormalValue::String(format!("h{hour:03}"))],
                        suffix_values: vec![],
                    })
                    .collect(),
            },
            limit: None,
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };
        {
            let mut scan = std::pin::pin!(fetcher.get_by_index_scan("Events", &params));
            assert!(futures::poll!(scan.as_mut()).is_pending());
        }
        fetcher.take_txn().await.unwrap().discard().unwrap();
    })
    .unwrap()
}

/// Probing an empty branch still consumes work in every fetcher variant.
#[test]
fn empty_or_branches_yield_in_every_fetcher() {
    workers::block_on(async {
        use query::planner::index_selection::{IndexScanParams, IndexScanType};
        let (db, _store) = seeded_db().await;
        let params = IndexScanParams {
            index_name: "Events_hour_ASC".into(),
            scan_type: IndexScanType::OrScan {
                branches: (0..HOURS)
                    .map(|hour| IndexScanType::InScan {
                        values: vec![NormalValue::String(format!("missing{hour:03}"))],
                        suffix_values: vec![],
                    })
                    .collect(),
            },
            limit: None,
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };
        let fetchers: Vec<Box<dyn query::DocFetcher>> = vec![
            Box::new(DbDocFetcher::new(db.new_txn(true).await.unwrap())),
            Box::new(LensedAutoCommitFetcher::new(db.clone())),
            Box::new(db::LensedDocFetcher::new(
                db.clone(),
                db.new_txn(true).await.unwrap(),
                db.lens_store().clone(),
            )),
        ];
        for fetcher in fetchers {
            {
                let mut scan = std::pin::pin!(fetcher.get_by_index_scan("Events", &params));
                assert!(futures::poll!(scan.as_mut()).is_pending());
            }
            let result = fetcher.get_by_index_scan("Events", &params).await.unwrap();
            assert!(result.doc_ids().is_empty());
        }
    })
    .unwrap()
}

/// Resolving a small index page shares the scan's budget instead of starting
/// an unbounded second loop.
#[test]
fn index_resolution_shares_the_scan_budget() {
    workers::block_on(async {
        use query::planner::index_selection::{IndexScanParams, IndexScanType};
        use query::DocFetcher;
        let (db, _store) = seeded_db().await;
        let fetcher = DbDocFetcher::new(db.new_txn(true).await.unwrap());
        let params = IndexScanParams {
            index_name: "Events_market_ASC".into(),
            scan_type: IndexScanType::PrefixScan {
                prefix_values: vec![],
                reverse: false,
            },
            limit: Some(32),
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };
        {
            let mut scan = std::pin::pin!(fetcher.get_by_index_scan("Events", &params));
            assert!(futures::poll!(scan.as_mut()).is_pending());
        }
        fetcher.take_txn().await.unwrap().discard().unwrap();
    })
    .unwrap()
}

#[test]
fn ordered_composite_page_streams_only_matching_documents() {
    workers::block_on(async {
        let store = Arc::new(CountingStore::new(RegolithStore::in_memory().unwrap()));
        let db = Arc::new(DB::from_arc(Arc::clone(&store)).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type Events @index(name: "Events_scope_seq", unique: true, includes: [{field: "market"}, {field: "hour"}, {field: "seq"}]) {
                market: String
                hour: String
                seq: Int
            }"#,
        )
        .await
        .unwrap();
        let docs = (0..COLLECTION_SIZE)
            .map(|seq| {
                let mut doc = Document::new(schema());
                doc.set("market", NormalValue::String("zcat".into()))
                    .unwrap();
                doc.set("hour", NormalValue::String("h000".into())).unwrap();
                doc.set("seq", NormalValue::Int(seq as i64)).unwrap();
                doc
            })
            .collect();
        AutoCommitMutator::new(db.clone())
            .create_many("Events", docs)
            .await
            .unwrap();
        let runner = query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            db::DbCollectionProvider::new_arc(db.clone()),
        );
        let before = store.point_gets();
        let response = runner
            .execute(QueryRequest::new(
                r#"{
            Events(filter: {market: {_eq: "zcat"}, hour: {_eq: "h000"}, seq: {_lt: 993}},
                   order: [{seq: DESC}], offset: 2, limit: 5) {seq}
        }"#,
            ))
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let values = response.data.as_ref().unwrap()["Events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["seq"].as_i64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(values, [990, 989, 988, 987, 986]);
        let reads = store.point_gets() - before;
        assert!(
            reads < COLLECTION_SIZE * 2,
            "page performed {reads} point reads"
        );
    })
    .unwrap()
}
