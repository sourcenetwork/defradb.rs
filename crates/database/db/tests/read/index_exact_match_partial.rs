//! An `ExactMatch` naming fewer values than a composite index has fields must
//! find the entries whose leading fields equal them.
//!
//! An exact match reads the doc short ID right after the encoded values, so a
//! match on only the first field of `[category, rank]` finds the encoded
//! `rank` where the short ID should be and fails with "index key missing doc
//! short ID suffix". Join code builds exactly this scan — a chunk collection's
//! `_sourceID` column carries an index that continues into `hash` and
//! `sourceCID` — so a partial match is a match on those leading fields.

use crate::common::schema::parsed;
use db::database::DB;
use db::DbDocFetcher;
use db::DbDocMutator;
use document::Document;
use document::NormalValue;
use query::mutator::DocMutator;
use query::planner::index_selection::IndexScanParams;
use query::planner::index_selection::IndexScanType;
use query::runner::DocFetcher;
use schema::CollectionVersion;
use std::sync::Arc;
use storage::RegolithStore;

const COLLECTION: &str = "products";
const INDEX: &str = "by_category_rank";

/// Two categories, and ranks that repeat inside one, so a partial match
/// returning everything or a single entry cannot pass by luck.
const SEED: [(&str, &str, i64); 5] = [
    ("a1", "a", 1),
    ("b1", "b", 2),
    ("a2", "a", 3),
    ("b2", "b", 4),
    ("a3", "a", 2),
];

const PRODUCTS_SDL: &str = r#"type products @index(name: "by_category_rank", includes: [{field: "category"}, {field: "rank"}]) { category: String rank: Int name: String }"#;

fn schema() -> CollectionVersion {
    parsed(PRODUCTS_SDL)
}

/// Returns (name, doc_id) per seeded document, in insertion order.
async fn populated() -> (Arc<DB<RegolithStore>>, Vec<(String, String)>) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).expect("a database"));
    db.add_collection(&defra_core::RequestContext::ambient(), PRODUCTS_SDL)
        .await
        .expect("the collection must register");

    let txn = db.new_txn(false).await.unwrap();
    let mutator = DbDocMutator::new(db.clone(), txn);
    let mut seeded = Vec::new();
    for (name, category, rank) in SEED {
        let mut doc = Document::new(schema());
        doc.set("category", NormalValue::String(category.to_string()))
            .unwrap();
        doc.set("rank", NormalValue::Int(rank)).unwrap();
        doc.set("name", NormalValue::String(name.to_string()))
            .unwrap();
        let created = mutator
            .create(COLLECTION, doc)
            .await
            .expect("the document must be created");
        seeded.push((name.to_string(), created.doc_id.to_string()));
    }
    mutator
        .take_txn()
        .await
        .expect("the mutator still holds its transaction")
        .commit()
        .await
        .unwrap();

    (db, seeded)
}

async fn exact_match(db: &Arc<DB<RegolithStore>>, values: Vec<NormalValue>) -> Vec<String> {
    let txn = db.new_txn(true).await.unwrap();
    DbDocFetcher::new(txn)
        .get_by_index_scan(
            COLLECTION,
            &IndexScanParams {
                index_name: INDEX.to_string(),
                scan_type: IndexScanType::ExactMatch { values },
                limit: None,
                offset: 0,
                value_filter: None,
                cursor_seek: None,
            },
        )
        .await
        .expect("the exact match must run")
        .into_doc_ids()
}

#[test]
fn exact_match_on_a_prefix_of_a_composite_index_finds_its_entries() {
    workers::block_on(async {
        let (db, seeded) = populated().await;

        let mut expected: Vec<String> = seeded
            .iter()
            .filter(|(name, _)| name.starts_with('a'))
            .map(|(_, id)| id.clone())
            .collect();
        expected.sort();
        assert_eq!(
            expected.len(),
            3,
            "the seed must put several entries under 'a'"
        );

        let mut got = exact_match(&db, vec![NormalValue::String("a".to_string())]).await;
        got.sort();
        assert_eq!(
            got, expected,
            "a match on the leading field alone must return every entry under it"
        );
    })
    .unwrap()
}

#[test]
fn exact_match_on_every_field_of_a_composite_index_still_narrows_to_one_entry() {
    workers::block_on(async {
        let (db, seeded) = populated().await;

        let expected: String = seeded
            .iter()
            .find(|(name, _)| name == "a2")
            .map(|(_, id)| id.clone())
            .expect("a2 is seeded");

        let got = exact_match(
            &db,
            vec![NormalValue::String("a".to_string()), NormalValue::Int(3)],
        )
        .await;
        assert_eq!(
            got,
            vec![expected],
            "a full match must return only its entry"
        );
    })
    .unwrap()
}

#[test]
fn exact_match_on_a_prefix_that_matches_nothing_is_empty() {
    workers::block_on(async {
        let (db, _) = populated().await;

        let got = exact_match(&db, vec![NormalValue::String("z".to_string())]).await;
        assert!(got.is_empty(), "an unmatched prefix must return no entries");
    })
    .unwrap()
}
