//! Raw page streams hold a page within its byte limit and lose no document.

use std::sync::Arc;

use db::DB;
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::fetcher::{DocFetcher, RawDocStream};
use query::planner::index_selection::{IndexScanParams, IndexScanType};
use query::DocMutator;
use storage::RegolithStore;

const LIMIT: usize = 3_000;

async fn drain(stream: &mut dyn RawDocStream) -> Vec<Vec<(u64, usize)>> {
    let mut pages = Vec::new();
    loop {
        let page = stream.next_page(100, LIMIT).await.unwrap();
        if page.is_empty() {
            return pages;
        }
        pages.push(
            page.iter()
                .map(|e| (e.short_id, e.raw_bytes.len()))
                .collect(),
        );
    }
}

fn assert_pages(pages: &[Vec<(u64, usize)>], expected: &[u64]) {
    for page in pages {
        let bytes: usize = page.iter().map(|(_, len)| len).sum();
        assert!(
            page.len() == 1 || bytes <= LIMIT,
            "page of {} entries holds {bytes} bytes",
            page.len()
        );
    }
    assert!(
        pages.iter().any(|p| p.len() == 1 && p[0].1 > LIMIT),
        "oversized document missing"
    );
    let ids: Vec<u64> = pages.iter().flatten().map(|(id, _)| *id).collect();
    assert_eq!(ids, expected);
}

#[test]
fn raw_pages_stay_within_the_byte_limit_and_keep_every_document() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        let version = db
            .add_collection(
                &RequestContext::ambient(),
                r#"type Large @index(name: "grp_n", includes: [{field: "grp"}, {field: "n"}]) { grp: String n: Int body: String }"#,
            )
            .await
            .unwrap()
            .remove(0);
        let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
        for n in 0..12i64 {
            let size = if n == 6 { 8_000 } else { 1_800 };
            let mut doc = Document::new(version.clone());
            doc.set("grp", NormalValue::String("g".to_owned())).unwrap();
            doc.set("n", NormalValue::Int(n)).unwrap();
            doc.set("body", NormalValue::String("x".repeat(size))).unwrap();
            mutator.create("Large", doc).await.unwrap();
        }
        let fetcher = db::AutoCommitFetcher::new(db);

        let mut scan = fetcher
            .open_raw_collection_stream("Large", &version.version_id, false, false, None)
            .await
            .unwrap()
            .unwrap();
        let scan_pages = drain(scan.as_mut()).await;
        let scan_ids: Vec<u64> = scan_pages.iter().flatten().map(|(id, _)| *id).collect();
        assert_eq!(scan_ids.len(), 12);
        assert_pages(&scan_pages, &scan_ids);

        let params = IndexScanParams {
            index_name: "grp_n".to_owned(),
            scan_type: IndexScanType::PrefixScan {
                prefix_values: vec![NormalValue::String("g".to_owned())],
                reverse: false,
            },
            limit: None,
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };
        let mut index = fetcher
            .open_raw_index_stream("Large", &version.version_id, &params, false, false, None)
            .await
            .unwrap()
            .unwrap();
        let index_pages = drain(index.as_mut()).await;
        let mut sorted: Vec<u64> = index_pages.iter().flatten().map(|(id, _)| *id).collect();
        let in_order = sorted.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 12, "every document exactly once");
        assert_pages(&index_pages, &in_order);
    })
    .unwrap();
}

#[test]
fn raw_index_stream_reads_a_partial_exact_match_on_a_composite_index() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        let version = db
            .add_collection(
                &RequestContext::ambient(),
                r#"type Blob @index(name: "grp_n", includes: [{field: "grp"}, {field: "n"}]) { grp: String n: Int }"#,
            )
            .await
            .unwrap()
            .remove(0);
        let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
        let mut created = Vec::new();
        for n in 0..3i64 {
            let mut doc = Document::new(version.clone());
            doc.set("grp", NormalValue::String("g".to_owned())).unwrap();
            doc.set("n", NormalValue::Int(n)).unwrap();
            let created_doc = mutator.create("Blob", doc).await.unwrap();
            created.push(created_doc.doc_id.to_string());
        }
        let fetcher = db::AutoCommitFetcher::new(db);
        let params = IndexScanParams {
            index_name: "grp_n".to_owned(),
            scan_type: IndexScanType::ExactMatch {
                values: vec![NormalValue::String("g".to_owned())],
            },
            limit: None,
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };
        let mut index = fetcher
            .open_raw_index_stream("Blob", &version.version_id, &params, false, false, Some(3))
            .await
            .unwrap()
            .unwrap();
        let pages = drain(index.as_mut()).await;
        let mut ids: Vec<u64> = pages.iter().flatten().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        assert_eq!(ids.len(), 3, "a partial ExactMatch must find every entry under the prefix");
        let mut resolved = index.resolve_doc_ids(&ids).await.unwrap();
        resolved.sort();
        created.sort();
        assert_eq!(
            resolved.into_iter().flatten().collect::<Vec<_>>(),
            created,
            "the stream must resolve every document under the prefix"
        );
    })
    .unwrap();
}
