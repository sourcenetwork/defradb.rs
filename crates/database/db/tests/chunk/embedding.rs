//! A chunk write never waits for the model: how many requests a write and the
//! drain after it send, counted through the real query runner. testo checks
//! the vectors themselves.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use db::chunk::split::{split, ChunkConfig, SplitterVersion};
use db::write::autocommit::batch::BatchMutator;
use db::{AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher};
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use serde_json::{json, Value};

use crate::common::fixture::make_test_db_with_bus;
use crate::common::http::HttpServer;

const CONFIG: ChunkConfig = ChunkConfig {
    version: SplitterVersion::CURRENT,
    max_chars: 64,
    overlap: 0,
};
const PARAGRAPHS: usize = 4;
const ARTICLES: usize = 3;

/// An embedding provider that counts the requests it answers.
pub(super) struct Provider {
    requests: Arc<AtomicUsize>,
    server: HttpServer,
}

impl Provider {
    pub(super) fn start() -> Self {
        let requests = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&requests);
        let server = HttpServer::start(&["/embeddings"], move |request| {
            counted.fetch_add(1, Ordering::SeqCst);
            let inputs: Vec<String> = match &request.body["input"] {
                Value::String(text) => vec![text.clone()],
                other => serde_json::from_value(other.clone()).unwrap(),
            };
            let data: Vec<Value> = inputs
                .iter()
                .enumerate()
                .map(|(index, text)| json!({"index": index, "embedding": [text.len(), 1]}))
                .collect();
            json!({ "data": data })
        });
        Self { requests, server }
    }

    /// `@embedding` arguments for this provider.
    fn embedding(&self, field: &str) -> String {
        format!(
            r#"@embedding(fields: ["{field}"], provider: "openai", model: "test-model", url: "{}")"#,
            self.server.url()
        )
    }

    /// `Article` with an embedded chunked `body`, and `extra` fields.
    pub(super) fn sdl(&self, extra: &str) -> String {
        format!(
            "type Article {{ body: String @chunk(maxChars: 64) body_v: [Float32!] {} {extra} }}",
            self.embedding("body")
        )
    }

    pub(super) fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

/// Article `n`'s text, with paragraph `edited` changed when given, escaped
/// for a GraphQL string.
fn book(n: usize, edited: Option<usize>) -> String {
    (0..PARAGRAPHS)
        .map(|i| match edited == Some(i) {
            true => format!("Paragraph {i} of article {n} was edited to say more."),
            false => format!("Paragraph {i} of article {n} tells its own story."),
        })
        .collect::<Vec<_>>()
        .join("\\n\\n")
}

fn chunk_count(text: &str) -> u64 {
    split(&text.replace("\\n", "\n"), &CONFIG).len() as u64
}

pub(super) type Runner = QueryRunner<
    LensedAutoCommitFetcher<storage::RegolithStore>,
    DbTransactionRegistry<storage::RegolithStore>,
>;

pub(super) async fn setup(sdl: &str) -> (Arc<db::DB<storage::RegolithStore>>, Runner) {
    let (db, _bus) = make_test_db_with_bus().await;
    db.add_collection(&defra_core::RequestContext::ambient(), sdl)
        .await
        .expect("schema");
    let runner = runner(&db);
    (db, runner)
}

/// A database like a node's: its owed work runs on the pool, so each chunk gets
/// its vector after the write that owed it, in its own transaction.
pub(super) async fn started(
    sdl: &str,
) -> (Arc<db::DB<storage::RegolithStore>>, Runner, db::Background) {
    let options = db::DbOptions::default().with_pool(crate::common::worker_io::pool().clone());
    let db = Arc::new(
        db::DB::with_options(storage::RegolithStore::in_memory().unwrap(), options).unwrap(),
    );
    db.add_collection(&defra_core::RequestContext::ambient(), sdl)
        .await
        .expect("schema");
    let task = Arc::clone(&db).start_owed_work();
    let runner = runner(&db);
    (db, runner, task)
}

/// Waits until the chunk collection `chunks` owes no vector and none of its
/// chunks is failing, so a query sees every vector it scores.
pub(super) async fn embedded(db: &Arc<db::DB<storage::RegolithStore>>, chunks: &str) {
    let start = std::time::Instant::now();
    loop {
        let status = db.embedding_status(chunks).await.unwrap();
        if status.pending == 0 && status.failing == 0 {
            return;
        }
        assert!(start.elapsed().as_secs() < 20, "{status:?}");
        workers::sleep(std::time::Duration::from_millis(20))
            .unwrap()
            .await;
    }
}

pub(super) fn runner(db: &Arc<db::DB<storage::RegolithStore>>) -> Runner {
    QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(db)),
        DbCollectionProvider::new_arc(Arc::clone(db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(db))),
    )
    .with_mutator(Arc::new(AutoCommitMutator::new(Arc::clone(db))))
}

pub(super) async fn run(runner: &Runner, query: &str) -> Value {
    let response = runner.execute(QueryRequest::new(query)).await;
    assert!(!response.has_errors(), "{:?}", response.errors);
    response.data.expect("data")
}

async fn run_in_txn(runner: &Runner, query: &str) -> Value {
    let txn = runner.begin_txn(false).await.unwrap();
    let response = runner.execute_in_txn(QueryRequest::new(query), &txn).await;
    assert!(!response.has_errors(), "{:?}", response.errors);
    runner.commit_txn(&txn).await.unwrap();
    response.data.expect("data")
}

fn add_articles(articles: &[String]) -> String {
    format!(
        "mutation {{ add_Article(input: [{}]) {{ _docID }} }}",
        articles.join(", ")
    )
}

fn books(count: usize) -> Vec<String> {
    (0..count)
        .map(|n| format!(r#"{{body: "{}"}}"#, book(n, None)))
        .collect()
}

fn doc_ids(data: &Value, mutation: &str) -> Vec<String> {
    data[mutation]
        .as_array()
        .unwrap()
        .iter()
        .map(|doc| doc["_docID"].as_str().unwrap().to_owned())
        .collect()
}

/// Waves and the inputs they fetched since the process started. nextest runs
/// each test in its own process, so these are this test's.
fn waves_and_inputs() -> (u64, u64) {
    let stats = query::prepared::input_wait_stats();
    (
        stats.waves.load(Ordering::Relaxed),
        stats.inputs.load(Ordering::Relaxed),
    )
}

/// What the node owes the chunks of `body`.
async fn owed(db: &db::DB<storage::RegolithStore>) -> u64 {
    db.embedding_status("Article__body_chunk")
        .await
        .unwrap()
        .pending
}

#[test]
fn a_create_of_several_articles_owes_every_chunk_and_asks_once_after_it() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("")).await;
        let before = waves_and_inputs();

        let data = run(&runner, &add_articles(&books(ARTICLES))).await;

        assert_eq!(waves_and_inputs(), before);
        assert_eq!(provider.requests(), 0);
        assert_eq!(doc_ids(&data, "add_Article").len(), ARTICLES);
        assert_eq!(
            owed(&db).await,
            ARTICLES as u64 * chunk_count(&book(0, None))
        );
        db.drain_chunk_embeddings().await.unwrap();
        assert_eq!(provider.requests(), 1);
        assert_eq!(owed(&db).await, 0);
    })
    .unwrap()
}

#[test]
fn a_create_of_several_articles_in_a_transaction_waits_for_nothing() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("")).await;
        let before = waves_and_inputs();

        run_in_txn(&runner, &add_articles(&books(ARTICLES))).await;

        assert_eq!(waves_and_inputs(), before);
        assert_eq!(provider.requests(), 0);
        assert_eq!(
            owed(&db).await,
            ARTICLES as u64 * chunk_count(&book(0, None))
        );
    })
    .unwrap()
}

#[test]
fn a_bad_article_after_a_good_one_fails_the_write_and_owes_nothing() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("title: String @index(unique: true)")).await;
        let twins: Vec<String> = (0..2)
            .map(|n| format!(r#"{{title: "same", body: "{}"}}"#, book(n, None)))
            .collect();

        let response = runner
            .execute(QueryRequest::new(add_articles(&twins)))
            .await;

        let errors = format!("{:?}", response.errors);
        assert!(errors.contains("unique"), "{errors}");
        let stored = run(
            &runner,
            "query { Article { _docID } Article__body_chunk { _docID } }",
        )
        .await;
        assert_eq!(stored, json!({ "Article": [], "Article__body_chunk": [] }));
        assert_eq!(owed(&db).await, 0);
        db.drain_chunk_embeddings().await.unwrap();
        assert_eq!(provider.requests(), 0);
    })
    .unwrap()
}

#[test]
fn a_create_with_two_chunked_fields_owes_both() {
    workers::block_on(async {
        let provider = Provider::start();
        let summary = format!(
            "summary: String @chunk(maxChars: 64) summary_v: [Float32!] {}",
            provider.embedding("summary")
        );
        let (db, runner) = setup(&provider.sdl(&summary)).await;
        let before = waves_and_inputs();

        run(
            &runner,
            &add_articles(&[format!(
                r#"{{body: "{}", summary: "{}"}}"#,
                book(0, None),
                book(1, None)
            )]),
        )
        .await;

        assert_eq!(waves_and_inputs(), before);
        db.drain_chunk_embeddings().await.unwrap();
        // One request per chunk collection.
        assert_eq!(provider.requests(), 2);
        let chunks = run(
            &runner,
            "{ Article__body_chunk { body_v } Article__summary_chunk { summary_v } }",
        )
        .await;
        for (collection, field) in [
            ("Article__body_chunk", "body_v"),
            ("Article__summary_chunk", "summary_v"),
        ] {
            for chunk in chunks[collection].as_array().unwrap() {
                assert!(chunk[field].is_array(), "{chunk}");
            }
        }
    })
    .unwrap()
}

/// Updates several articles to one new text. Patching `tags` too makes the
/// update read whole documents instead of only the parts it writes.
async fn update_several(in_txn: bool, also_tags: bool) {
    let provider = Provider::start();
    let (db, runner) = setup(&provider.sdl("tags: [String]")).await;
    let created = run(&runner, &add_articles(&books(ARTICLES))).await;
    db.drain_chunk_embeddings().await.unwrap();
    let ids = doc_ids(&created, "add_Article");
    let before = waves_and_inputs();
    let tags = if also_tags { r#", tags: ["new"]"# } else { "" };
    let update = format!(
        r#"mutation {{ update_Article(docID: {ids:?}, input: {{body: "{}"{tags}}}) {{ _docID }} }}"#,
        book(9, None)
    );

    match in_txn {
        true => run_in_txn(&runner, &update).await,
        false => run(&runner, &update).await,
    };

    assert_eq!(waves_and_inputs(), before);
    assert_eq!(
        owed(&db).await,
        ARTICLES as u64 * chunk_count(&book(9, None))
    );
    db.drain_chunk_embeddings().await.unwrap();
    // Every article gets the same text, so the model is asked for it once.
    assert_eq!(provider.requests(), 2);
    assert_eq!(owed(&db).await, 0);
}

#[test]
fn an_update_of_several_articles_waits_for_nothing() {
    workers::block_on(update_several(false, false)).unwrap()
}

#[test]
fn an_update_of_several_whole_articles_waits_for_nothing() {
    workers::block_on(update_several(false, true)).unwrap()
}

#[test]
fn an_update_in_a_transaction_waits_for_nothing() {
    workers::block_on(update_several(true, false)).unwrap()
}

/// The node's embedding cache would answer the unchanged chunks without a
/// call, so only the count shows that they are not owed at all.
#[test]
fn an_edit_owes_only_the_chunk_it_changes() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("")).await;
        let created = run(&runner, &add_articles(&books(1))).await;
        db.drain_chunk_embeddings().await.unwrap();
        let doc_id = &doc_ids(&created, "add_Article")[0];

        run(
            &runner,
            &format!(
                r#"mutation {{ update_Article(docID: "{doc_id}", input: {{body: "{}"}}) {{ _docID }} }}"#,
                book(0, Some(2))
            ),
        )
        .await;

        assert_eq!(owed(&db).await, 1);
    })
    .unwrap()
}

/// The edit deleted the chunk the revert brings back, so the revert makes it
/// again under its own commit and owes it a vector.
#[test]
fn a_revert_owes_only_the_chunk_it_makes_again() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("")).await;
        let created = run(&runner, &add_articles(&books(1))).await;
        let doc_id = &doc_ids(&created, "add_Article")[0];
        let set_body = |body: String| {
            format!(
                r#"mutation {{ update_Article(docID: "{doc_id}", input: {{body: "{body}"}}) {{ _docID }} }}"#
            )
        };
        run(&runner, &set_body(book(0, Some(2)))).await;
        db.drain_chunk_embeddings().await.unwrap();

        run(&runner, &set_body(book(0, None))).await;

        assert_eq!(owed(&db).await, 1);
    })
    .unwrap()
}

/// A statement run straight on the transaction's mutator, as a run with no
/// write preparation does: the first article waits for its title's vector
/// before it draws a short ID, the second brings its own and draws one in
/// the first run.
#[test]
fn a_create_keeps_its_short_id_when_one_before_it_waits_for_an_input() {
    workers::block_on(async {
        let provider = Provider::start();
        let title = format!(
            "title: String title_v: [Float32!] {}",
            provider.embedding("title")
        );
        let sdl = provider.sdl(&title);
        let (db, _runner) = setup(&sdl).await;
        let article = |title: Option<&str>, n: usize| {
            let collection = query::parse_sdl(&sdl)
                .unwrap()
                .into_iter()
                .find(|c| c.name == "Article")
                .unwrap();
            let mut doc = Document::new(collection);
            match title {
                Some(title) => doc.set("title", NormalValue::String(title.into())).unwrap(),
                // A vector given by the user is never asked of the model.
                None => doc
                    .set("title_v", NormalValue::Float64Array(vec![0.0, 1.0]))
                    .unwrap(),
            }
            doc.set(
                "body",
                NormalValue::String(book(n, None).replace("\\n", "\n")),
            )
            .unwrap();
            doc
        };
        let memo = query::prepared::PreparedInputMemo::default();
        let ids = loop {
            let owner = db::DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
            let statement = owner.with_prepared_inputs(memo.clone()).unwrap();
            let docs = vec![article(Some("t"), 0), article(None, 1)];
            match statement.create_many("Article", docs).await {
                Ok(created) => {
                    drop(statement);
                    owner.take_txn().await.unwrap().commit().await.unwrap();
                    break created
                        .into_iter()
                        .map(|c| c.doc_id.to_string())
                        .collect::<Vec<_>>();
                }
                Err(query::error::QueryError::NeedsInput(request)) => {
                    drop(statement);
                    owner.take_txn().await.unwrap().discard().unwrap();
                    memo.answer_wave(&request, |wave| owner.resolve_prepared_inputs(wave))
                        .await
                        .unwrap();
                }
                Err(error) => panic!("create failed: {error}"),
            }
        };

        let txn = db.new_txn(true).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        let mut short_ids = Vec::new();
        for id in &ids {
            let doc_ref = db::docid::map::get_doc_ref(&systemstore, id)
                .await
                .unwrap()
                .unwrap();
            short_ids.push(doc_ref.doc_short_id);
        }
        drop(systemstore);
        txn.force_discard().unwrap();
        assert!(
            short_ids[1] < short_ids[0],
            "the second article drew first and keeps that ID: {short_ids:?}"
        );
    })
    .unwrap()
}

#[test]
fn a_chunk_write_without_prepared_inputs_owes_its_vectors() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, _runner) = setup(&provider.sdl("")).await;
        let collection = query::parse_sdl(&provider.sdl(""))
            .unwrap()
            .into_iter()
            .find(|c| c.name == "Article")
            .unwrap();
        let mut doc = Document::new(collection);
        doc.set(
            "body",
            NormalValue::String(book(0, None).replace("\\n", "\n")),
        )
        .unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let batch = BatchMutator::new(Arc::clone(&db), Arc::new(txn)).await;

        batch.create("Article", doc).await.unwrap();
        batch.take_txn().await.unwrap().commit().await.unwrap();

        assert_eq!(owed(&db).await, chunk_count(&book(0, None)));
    })
    .unwrap()
}

#[test]
fn a_failed_sibling_starts_no_further_embedding_windows() {
    use query::prepared::{PreparedInputKind, PreparedInputRequest};

    workers::block_on(async {
        let texts = Arc::new(AtomicUsize::new(0));
        let server = HttpServer::start(&["/embeddings"], {
            let texts = Arc::clone(&texts);
            move |request| {
                let inputs: Vec<String> = match &request.body["input"] {
                    Value::String(text) => vec![text.clone()],
                    other => serde_json::from_value(other.clone()).unwrap(),
                };
                texts.fetch_add(inputs.len(), Ordering::SeqCst);
                let data: Vec<Value> = (0..inputs.len())
                    .map(|index| json!({ "index": index, "embedding": [1] }))
                    .collect();
                json!({ "data": data })
            }
        });
        let (db, _bus) = make_test_db_with_bus().await;
        let mutator = AutoCommitMutator::new(db);
        // The ambient context has no signer, so this input fails at once.
        let mut wave = vec![PreparedInputRequest::new(
            PreparedInputKind::Signature,
            b"unsigned".to_vec(),
        )];
        wave.extend((0..2049).map(|index| {
            PreparedInputRequest::new(
                PreparedInputKind::Embedding,
                serde_json::to_vec(&json!({
                    "provider": "openai", "url": server.url(), "model": "sibling-failure",
                    "api_key": "", "text": format!("text {index}"),
                }))
                .unwrap(),
            )
        }));
        let error = mutator.resolve_prepared_inputs(wave).await.unwrap_err();
        assert!(
            error.to_string().contains("no configured signer"),
            "{error}"
        );
        let embedded = texts.load(Ordering::SeqCst);
        assert!(
            embedded <= 1024,
            "{embedded} texts embedded after a sibling input had already failed the wave"
        );
    })
    .unwrap();
}
