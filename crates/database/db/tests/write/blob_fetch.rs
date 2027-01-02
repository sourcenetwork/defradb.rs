//! A read of a large Blob value whose pieces are not here asks for them, and
//! runs again once they are.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use db::read::blob::BlobSupply;
use db::read::blob_version::VersionOnly;
use db::{
    AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB,
};
use defra_core::RequestContext;
use query::fetcher::{BlobFetch, BlobFetched, BlobMissing, BlobSource};
use query::{QueryExecutor, QueryRequest, QueryRunner};

use super::blob_pieces_read::{add_recording, bytes, decoded, disown, owned_root, run, LARGE, SDL};
use crate::common::fixture::make_test_db_with_bus;

async fn node() -> (Arc<DB>, Arc<dyn QueryExecutor>) {
    let (db, _) = make_test_db_with_bus().await;
    db.add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let runner = QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(&db)),
        DbCollectionProvider::new_arc(Arc::clone(&db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(&db))),
    )
    .with_mutator(Arc::new(AutoCommitMutator::new(Arc::clone(&db))));
    (db, Arc::new(runner))
}

/// Answers from the bytes the node still stores, as a peer would.
pub(crate) struct FakePeer {
    db: Weak<DB>,
    has_it: AtomicBool,
    lists: AtomicUsize,
    pieces: AtomicUsize,
    running: AtomicUsize,
    most: AtomicUsize,
}

impl FakePeer {
    pub(crate) fn bound_to(db: &Arc<DB>, has_it: bool) -> Arc<Self> {
        let peer = Self::unbound(Arc::downgrade(db));
        peer.has_it.store(has_it, Ordering::SeqCst);
        db.set_blob_supply(Arc::clone(&peer) as Arc<dyn BlobSupply>);
        peer
    }

    /// A peer that has everything, for a supply of the test's own to ask.
    pub(crate) fn unbound(db: Weak<DB>) -> Arc<Self> {
        Arc::new(Self {
            db,
            has_it: AtomicBool::new(true),
            lists: AtomicUsize::new(0),
            pieces: AtomicUsize::new(0),
            running: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
        })
    }

    pub(crate) fn brought(&self) -> (usize, usize) {
        (
            self.lists.load(Ordering::SeqCst),
            self.pieces.load(Ordering::SeqCst),
        )
    }

    async fn store(&self, wanted: &BlobFetch) {
        let db = self.db.upgrade().expect("the database is open");
        let store = db.piece_store();
        let root = BlobSource::parse(&wanted.source, wanted.sealed)
            .unwrap()
            .root();
        let list = store.get_list(root).await.unwrap().unwrap();
        match &wanted.missing {
            BlobMissing::List => {
                self.lists.fetch_add(1, Ordering::SeqCst);
                store.put_list_for(&wanted.doc_id, &list).await.unwrap();
            }
            BlobMissing::Pieces(places) => {
                self.pieces.fetch_add(places.len(), Ordering::SeqCst);
                for place in places {
                    let hash = list.entries()[*place].hash();
                    let piece = store.get(hash).await.unwrap().unwrap();
                    store
                        .put_piece_for(&wanted.doc_id, root, hash, &piece)
                        .await
                        .unwrap();
                }
            }
        }
    }
}

#[async_trait]
impl BlobSupply for FakePeer {
    async fn bring(&self, wanted: &BlobFetch) -> BlobFetched {
        if !self.has_it.load(Ordering::SeqCst) {
            return BlobFetched::Unavailable {
                version: Some("bafy-version".into()),
            };
        }
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(running, Ordering::SeqCst);
        // Lets the other fetches of the same wave start.
        futures_lite::future::yield_now().await;
        self.store(wanted).await;
        self.running.fetch_sub(1, Ordering::SeqCst);
        BlobFetched::Here
    }
}

/// `len` bytes that differ from another `seed`'s in every piece.
fn bytes_of(seed: u8, len: usize) -> Vec<u8> {
    bytes(len).into_iter().map(|byte| byte ^ seed).collect()
}

#[test]
fn a_query_brings_the_missing_pieces_and_answers() {
    workers::block_on(async {
        let (db, executor) = node().await;
        let audio = bytes(LARGE);
        let id = add_recording(executor.as_ref(), "talk", &audio).await;
        let root = owned_root(&db, &id).await;
        let count = db
            .piece_store()
            .get_list(root)
            .await
            .unwrap()
            .unwrap()
            .len();
        assert!(count > 1);
        assert_eq!(disown(&db, &id).await, 1);
        let peer = FakePeer::bound_to(&db, true);
        let ranged = "{ Recording { title audio { bytes(offset: 10, length: 20) } } }";

        for _ in 0..2 {
            let (data, errors) = run(executor.as_ref(), ranged).await;
            assert!(errors.is_empty(), "{errors:?}");
            let row = &data["Recording"][0];
            assert_eq!(row["title"], "talk");
            assert_eq!(decoded(&row["audio"]["bytes"]), audio[10..30]);
            assert_eq!(peer.brought(), (1, 1));
        }

        let (data, errors) = run(executor.as_ref(), "{ Recording { audio { bytes } } }").await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(decoded(&data["Recording"][0]["audio"]["bytes"]), audio);
        assert_eq!(peer.brought(), (1, count));
    })
    .unwrap()
}

#[test]
fn the_rows_of_one_query_are_brought_together() {
    workers::block_on(async {
        let (db, executor) = node().await;
        let titles = ["a", "b", "c"];
        for (seed, title) in titles.iter().enumerate() {
            let audio = bytes_of(seed as u8, LARGE);
            let id = add_recording(executor.as_ref(), title, &audio).await;
            assert_eq!(disown(&db, &id).await, 1);
        }
        let peer = FakePeer::bound_to(&db, true);

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording(order: {title: ASC}) { title audio { bytes } } }",
        )
        .await;

        assert!(errors.is_empty(), "{errors:?}");
        for (seed, title) in titles.iter().enumerate() {
            let row = &data["Recording"][seed];
            assert_eq!(row["title"], *title);
            assert_eq!(decoded(&row["audio"]["bytes"]), bytes_of(seed as u8, LARGE));
        }
        assert_eq!(peer.brought().0, 3);
        assert_eq!(peer.most.load(Ordering::SeqCst), 3);
    })
    .unwrap()
}

#[test]
fn a_value_no_peer_has_nulls_only_its_field() {
    workers::block_on(async {
        let (db, executor) = node().await;
        let kept = bytes_of(0, LARGE);
        add_recording(executor.as_ref(), "a", &kept).await;
        let gone = add_recording(executor.as_ref(), "b", &bytes_of(1, LARGE)).await;
        assert_eq!(disown(&db, &gone).await, 1);
        FakePeer::bound_to(&db, false);

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording(order: {title: ASC}) { title audio { hash size bytes } } }",
        )
        .await;

        let rows = &data["Recording"];
        assert_eq!(rows[0]["title"], "a");
        assert_eq!(rows[1]["title"], "b");
        for row in [&rows[0], &rows[1]] {
            assert!(row["audio"]["hash"].is_string());
            assert_eq!(row["audio"]["size"], LARGE);
        }
        assert_eq!(decoded(&rows[0]["audio"]["bytes"]), kept);
        assert!(rows[1]["audio"]["bytes"].is_null());
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0]
                .ends_with("not available offline. Field: Recording.audio, Version: bafy-version"),
            "{errors:?}"
        );
    })
    .unwrap()
}

#[test]
fn without_a_supply_the_error_names_no_version() {
    workers::block_on(async {
        let (db, executor) = node().await;
        let id = add_recording(executor.as_ref(), "talk", &bytes(LARGE)).await;
        assert_eq!(disown(&db, &id).await, 1);

        let (data, errors) =
            run(executor.as_ref(), "{ Recording { title audio { bytes } } }").await;

        assert_eq!(data["Recording"][0]["title"], "talk");
        assert!(data["Recording"][0]["audio"]["bytes"].is_null());
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].ends_with("not available offline. Field: Recording.audio"),
            "{errors:?}"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.offline")]
fn a_node_without_peers_names_the_version() {
    workers::block_on(async {
        let (db, executor) = node().await;
        let id = add_recording(executor.as_ref(), "talk", &bytes(LARGE)).await;
        assert_eq!(disown(&db, &id).await, 1);
        db.set_blob_supply(VersionOnly::new(&db));

        let (data, errors) =
            run(executor.as_ref(), "{ Recording { title audio { bytes } } }").await;

        let (commits, commit_errors) = run(
            executor.as_ref(),
            &format!(
                r#"{{ _commits(docID: "{id}", filter: {{fieldName: {{_eq: "audio"}}}}) {{ cid }} }}"#
            ),
        )
        .await;
        assert!(commit_errors.is_empty(), "{commit_errors:?}");
        let cid = commits["_commits"][0]["cid"].as_str().unwrap().to_string();

        assert_eq!(data["Recording"][0]["title"], "talk");
        assert!(data["Recording"][0]["audio"]["bytes"].is_null());
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].ends_with(&format!(
                "not available offline. Field: Recording.audio, Version: {cid}"
            )),
            "{errors:?}"
        );
    })
    .unwrap()
}

#[test]
fn the_supply_does_not_keep_the_database_open() {
    workers::block_on(async {
        let (db, executor) = node().await;
        let before = Arc::strong_count(&db);
        db.set_blob_supply(VersionOnly::new(&db));
        assert_eq!(Arc::strong_count(&db), before);
        let weak = Arc::downgrade(&db);
        drop(executor);
        drop(db);
        assert!(weak.upgrade().is_none());
    })
    .unwrap()
}

#[test]
fn a_read_in_an_explicit_transaction_brings_the_pieces_too() {
    workers::block_on(async {
        let (db, executor) = node().await;
        let audio = bytes(LARGE);
        let id = add_recording(executor.as_ref(), "talk", &audio).await;
        assert_eq!(disown(&db, &id).await, 1);
        let peer = FakePeer::bound_to(&db, true);

        let txn = executor.begin_txn(false).await.unwrap();
        let response = executor
            .execute_in_txn(QueryRequest::new("{ Recording { audio { bytes } } }"), &txn)
            .await;

        assert!(!response.has_errors(), "{:?}", response.errors);
        let data = serde_json::to_value(&response.data).unwrap();
        assert_eq!(decoded(&data["Recording"][0]["audio"]["bytes"]), audio);
        assert_eq!(peer.brought().0, 1);
        executor.commit_txn(&txn).await.unwrap();
    })
    .unwrap()
}

#[test]
fn a_mutation_that_answers_missing_bytes_writes_once() {
    workers::block_on(async {
        let (db, executor) = node().await;
        let audio = bytes(LARGE);
        let id = add_recording(executor.as_ref(), "talk", &audio).await;
        assert_eq!(disown(&db, &id).await, 1);
        let peer = FakePeer::bound_to(&db, true);

        let txn = executor.begin_txn(false).await.unwrap();
        let response = executor
            .execute_in_txn(
                QueryRequest::new(format!(
                    r#"mutation {{ update_Recording(docID: "{id}", input: {{title: "new"}}) {{ title audio {{ bytes(offset: 0, length: 5) }} }} }}"#
                )),
                &txn,
            )
            .await;

        assert!(!response.has_errors(), "{:?}", response.errors);
        let data = serde_json::to_value(&response.data).unwrap();
        let row = &data["update_Recording"][0];
        assert_eq!(row["title"], "new");
        assert_eq!(decoded(&row["audio"]["bytes"]), audio[..5]);
        assert_eq!(peer.brought(), (1, 1));
        executor.commit_txn(&txn).await.unwrap();

        let (data, errors) = run(
            executor.as_ref(),
            &format!(
                r#"{{ _commits(docID: "{id}", filter: {{fieldName: {{_eq: "title"}}}}) {{ cid }} }}"#
            ),
        )
        .await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(data["_commits"].as_array().unwrap().len(), 2, "{data}");
    })
    .unwrap()
}
