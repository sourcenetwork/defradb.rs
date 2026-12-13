//! Raw streams yield the core across skipped rows and decline a collection a migration applies to.

use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use db::{LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::fetcher::DocFetcher;
use query::mutator::DocMutator;
use storage::RegolithStore;

async fn database(sdl: &str) -> (Arc<DB<RegolithStore>>, schema::CollectionVersion) {
    let options = db::DbOptions::new().with_development(true);
    let mut raw =
        DB::open_from_arc_with_options(Arc::new(RegolithStore::in_memory().unwrap()), options)
            .await
            .unwrap();
    raw.set_lens_store(Arc::new(lens::MemoryTransformStore::new()));
    let db = Arc::new(raw);
    let version = db
        .add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap()
        .remove(0);
    (db, version)
}

#[test]
fn skipped_rows_yield_the_core_and_leave_only_live_rows() {
    workers::block_on(async {
        let (db, version) = database("type Note { n: Int }").await;
        let mutator = db::write::autocommit::AutoCommitMutator::new(db.clone());
        let mut live = None;
        for n in 0..9i64 {
            let mut doc = Document::new(version.clone());
            doc.set("n", NormalValue::Int(n)).unwrap();
            let created = mutator.create("Note", doc).await.unwrap();
            if n < 8 {
                mutator.delete("Note", &created.doc_id).await.unwrap();
            } else {
                live = Some(created.doc_id);
            }
        }
        let fetcher = db::AutoCommitFetcher::new(db);
        let mut stream = fetcher
            .open_raw_collection_stream("Note", &version.version_id, false, true, None)
            .await
            .unwrap()
            .unwrap();

        let mut pending = 0;
        let mut ids = Vec::new();
        loop {
            let mut next = std::pin::pin!(stream.next_page(2, 1 << 20));
            let mut cx = Context::from_waker(Waker::noop());
            let page = loop {
                match next.as_mut().poll(&mut cx) {
                    Poll::Ready(page) => break page.unwrap(),
                    Poll::Pending => pending += 1,
                }
            };
            if page.is_empty() {
                break;
            }
            ids.extend(page.into_iter().map(|e| e.doc_id.unwrap()));
        }
        assert!(pending > 0, "eight skipped rows never yielded the core");
        assert_eq!(ids, vec![live.unwrap().to_string()]);
    })
    .unwrap();
}

#[test]
fn a_collection_with_a_migration_is_declined_and_one_without_gets_a_stream() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("copy.wasm");
        std::fs::write(&path, b"module").unwrap();
        let (db, _) = database("type Users { age: Int }").await;
        let (plain, plain_version) = database("type Users { age: Int }").await;
        let patch =
            r#"[ { "op": "replace", "path": "/Users/Fields/age/Kind", "value": "String" } ]"#;
        let config =
            lens::LensConfig::new("", "", lens::LensModule::from_path(path.to_str().unwrap()));
        db.patch_collection(&RequestContext::ambient(), patch, Some(config))
            .await
            .unwrap();
        let migrated_version = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_owned();

        let migrated = LensedAutoCommitFetcher::new(db);
        assert!(migrated
            .open_raw_collection_stream("Users", &migrated_version, false, false, None)
            .await
            .unwrap()
            .is_none());

        let free = LensedAutoCommitFetcher::new(plain);
        assert!(free
            .open_raw_collection_stream("Users", &plain_version.version_id, false, false, None)
            .await
            .unwrap()
            .is_some());
    })
    .unwrap();
}
