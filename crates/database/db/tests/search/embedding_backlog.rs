//! The deferred embedding backlog while the provider is down: each failed
//! record waits out a doubling delay on the drain's clock, the backlog's
//! count is exposed, and past the cap new async writes are refused until the
//! provider answers and the log drains.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use db::{AutoCommitMutator, DbOptions, DB};
use defra_core::RequestContext;
use document::Document;
use query::error::QueryError;
use query::mutator::DocMutator;
use serde_json::json;
use storage::keys::embedding_pending_log;
use storage::RegolithStore;

use crate::http::HttpServer;

/// A clock the test moves by hand, in microseconds.
#[derive(Debug, Default)]
struct HandClock(AtomicU64);

impl HandClock {
    fn advance_secs(&self, secs: u64) {
        self.0.fetch_add(secs * 1_000_000, Ordering::SeqCst);
    }
}

impl workers::Clock for HandClock {
    fn now_micros(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// An embedding endpoint that fails while `down` is set and counts the
/// requests it gets; it answers one vector per text.
fn provider(down: Arc<AtomicBool>, asked: Arc<AtomicUsize>) -> HttpServer {
    HttpServer::start(&["/embeddings"], move |request| {
        asked.fetch_add(1, Ordering::SeqCst);
        assert!(!down.load(Ordering::SeqCst), "the provider is down");
        let texts = request.body["input"].as_array().map_or(1, Vec::len);
        let data: Vec<_> = (0..texts)
            .map(|index| json!({ "index": index, "embedding": [1.0, 0.0] }))
            .collect();
        json!({ "data": data })
    })
}

fn slow_provider(
    down: Arc<AtomicBool>,
    asked: Arc<AtomicUsize>,
    clock: Arc<HandClock>,
    advance_secs: u64,
) -> HttpServer {
    HttpServer::start(&["/embeddings"], move |request| {
        asked.fetch_add(1, Ordering::SeqCst);
        clock.advance_secs(advance_secs);
        assert!(!down.load(Ordering::SeqCst), "the provider is down");
        let texts = request.body["input"].as_array().map_or(1, Vec::len);
        let data: Vec<_> = (0..texts)
            .map(|index| json!({ "index": index, "embedding": [1.0, 0.0] }))
            .collect();
        json!({ "data": data })
    })
}

async fn database(url: &str, clock: Arc<HandClock>) -> Arc<DB<RegolithStore>> {
    let options = DbOptions::default()
        .with_async_embedding_cap(2)
        .with_async_embedding_clock(clock);
    let db = Arc::new(DB::with_options(RegolithStore::in_memory().unwrap(), options).unwrap());
    let sdl = format!(
        r#"type Texts {{
            text: String
            vector: [Float32!] @embedding(fields: ["text"], provider: "openai", model: "m", url: "{url}")
        }}"#
    );
    db.add_collection(&RequestContext::ambient(), &sdl)
        .await
        .unwrap();
    db
}

async fn add_async(db: &Arc<DB<RegolithStore>>, text: &str) -> query::error::Result<()> {
    let collection = db.get_collection("Texts").unwrap().unwrap();
    let mut doc = Document::new(collection.schema_arc());
    doc.set("text", text).unwrap();
    AutoCommitMutator::new(Arc::clone(db))
        .create_as(
            &RequestContext::default().with_async_embeddings(true),
            "Texts",
            doc,
        )
        .await
        .map(|_| ())
}

#[test]
fn a_full_backlog_refuses_async_writes_and_backs_off_until_the_provider_returns() {
    workers::block_on(async {
        let (down, asked) = (
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicUsize::new(0)),
        );
        let server = provider(Arc::clone(&down), Arc::clone(&asked));
        let clock = Arc::new(HandClock::default());
        let db = database(&server.url(), Arc::clone(&clock)).await;

        add_async(&db, "alpha").await.unwrap();
        add_async(&db, "bravo").await.unwrap();
        assert_eq!(db.embedding_backlog().pending, 2);
        assert_eq!(db.pending_embeddings().await.unwrap(), 2);

        let refused = add_async(&db, "charlie").await.unwrap_err();
        assert!(
            matches!(refused, QueryError::EmbeddingBacklogFull { cap: 2 }),
            "{refused:?}"
        );
        assert_eq!(
            refused.to_string(),
            "deferred embeddings are at their cap of 2: async embedding writes are refused \
             until the embedding provider catches up"
        );
        let backlog = db.embedding_backlog();
        assert_eq!((backlog.pending, backlog.cap, backlog.refused), (2, 2, 1));

        // The first failure puts both records one second out.
        db.drain_pending_embeddings().await.unwrap();
        assert_eq!(db.embedding_backlog().retried, 2);
        let after_first = asked.load(Ordering::SeqCst);
        assert!(after_first > 0, "the first pass asks the provider");
        db.drain_pending_embeddings().await.unwrap();
        assert_eq!(
            asked.load(Ordering::SeqCst),
            after_first,
            "nothing is due before its delay"
        );

        // The second failure doubles the delay to two seconds.
        clock.advance_secs(1);
        db.drain_pending_embeddings().await.unwrap();
        let after_second = asked.load(Ordering::SeqCst);
        assert!(after_second > after_first, "a due record is asked again");
        assert_eq!(db.embedding_backlog().retried, 4);
        clock.advance_secs(1);
        db.drain_pending_embeddings().await.unwrap();
        assert_eq!(
            asked.load(Ordering::SeqCst),
            after_second,
            "one second is not yet the doubled delay"
        );
        assert_eq!(db.embedding_backlog().pending, 2, "nothing is dropped");
        assert_eq!(db.pending_embeddings().await.unwrap(), 2);

        down.store(false, Ordering::SeqCst);
        clock.advance_secs(1);
        db.drain_pending_embeddings().await.unwrap();
        assert_eq!(db.embedding_backlog().pending, 0);
        assert_eq!(db.pending_embeddings().await.unwrap(), 0);

        add_async(&db, "charlie").await.unwrap();
        assert_eq!(db.embedding_backlog().pending, 1);
    })
    .unwrap()
}

#[test]
fn a_reopened_database_counts_the_records_its_log_holds() {
    workers::block_on(async {
        let (down, asked) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicUsize::new(0)));
        let server = provider(down, asked);
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let options = DbOptions::default().with_async_embedding_cap(2);
        let db = Arc::new(DB::from_arc_with_options(Arc::clone(&store), options.clone()).unwrap());
        let sdl = format!(
            r#"type Texts {{
                text: String
                vector: [Float32!] @embedding(fields: ["text"], provider: "openai", model: "m", url: "{}")
            }}"#,
            server.url()
        );
        db.add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        add_async(&db, "alpha").await.unwrap();
        add_async(&db, "bravo").await.unwrap();
        drop(db);

        let reopened = Arc::new(
            DB::open_from_arc_with_options(store, options)
                .await
                .unwrap(),
        );
        assert_eq!(reopened.embedding_backlog().pending, 2);
        assert!(matches!(
            add_async(&reopened, "charlie").await,
            Err(QueryError::EmbeddingBacklogFull { cap: 2 })
        ));
    })
    .unwrap()
}

#[test]
fn a_slow_failure_waits_from_when_it_ended() {
    workers::block_on(async {
        let clock = Arc::new(HandClock::default());
        let (down, asked) = (
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicUsize::new(0)),
        );
        let server = slow_provider(
            Arc::clone(&down),
            Arc::clone(&asked),
            Arc::clone(&clock),
            10,
        );
        let db = database(&server.url(), Arc::clone(&clock)).await;
        add_async(&db, "alpha").await.unwrap();

        db.drain_pending_embeddings().await.unwrap();
        let after_first = asked.load(Ordering::SeqCst);
        assert!(after_first > 0);
        db.drain_pending_embeddings().await.unwrap();
        assert_eq!(
            asked.load(Ordering::SeqCst),
            after_first,
            "the delay starts when the slow failure ends, not when the pass begins"
        );
    })
    .unwrap()
}

#[test]
fn an_undecodable_record_does_not_block_the_next_record() {
    workers::block_on(async {
        let (down, asked) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicUsize::new(0)),
        );
        let server = provider(down, asked);
        let clock = Arc::new(HandClock::default());
        let db = database(&server.url(), clock).await;
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();
        datastore
            .append(&embedding_pending_log(), b"not a pending embedding", None)
            .await
            .unwrap();
        drop(datastore);
        txn.commit().await.unwrap();
        add_async(&db, "alpha").await.unwrap();

        assert_eq!(db.drain_pending_embeddings().await.unwrap(), 1);
        assert_eq!(db.embedding_backlog().pending, 0);
        assert_eq!(db.pending_embeddings().await.unwrap(), 0);
    })
    .unwrap()
}
