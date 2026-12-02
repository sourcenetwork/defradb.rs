//! What becomes of the notes of chunks that go before they get their vectors
//! (`defra.chunk.embed.deferred.truncated`).

use defra_core::RequestContext;
use query::QueryExecutor;
use storage::keys::chunk_embed_log;
use storage::RegolithStore;

use super::embedding::{run, setup, Provider};

const CHUNKS: &str = "Article__body_chunk";
const ADD: &str = r#"mutation { add_Article(input: {body: "One paragraph of it.\n\nAnother paragraph, with more words in it than the first."}) { _docID } }"#;

/// How many entries the log of the chunk collection `short_id` holds.
async fn notes(db: &db::DB<RegolithStore>, short_id: u32) -> usize {
    let txn = db.new_txn(true).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let log = chunk_embed_log(short_id);
    let mut iter = datastore
        .iterator(storage::corekv::IterOptions::default().with_prefix(log.entry_prefix().to_vec()))
        .await
        .unwrap();
    let mut notes = 0;
    while iter.next().await.unwrap().is_some() {
        notes += 1;
    }
    iter.close().await.unwrap();
    drop(iter);
    drop(datastore);
    txn.force_discard().unwrap();
    notes
}

fn short_id(db: &db::DB<RegolithStore>) -> u32 {
    db.get_collection(CHUNKS)
        .unwrap()
        .unwrap()
        .resolved_root_id()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.truncated")]
fn a_truncated_parents_notes_drain_without_the_model() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("")).await;
        run(&runner, ADD).await;
        let id = short_id(&db);
        assert_eq!(notes(&db, id).await, 2);

        db.truncate_collection_as(&RequestContext::ambient(), "Article", None)
            .await
            .unwrap();

        assert_eq!(db.embedding_status(CHUNKS).await.unwrap().pending, 0);
        db.drain_chunk_embeddings().await.unwrap();
        assert_eq!(notes(&db, id).await, 0);
        assert_eq!(provider.requests(), 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.truncated")]
fn a_deleted_collections_notes_drain_without_the_model() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("")).await;
        run(&runner, ADD).await;
        let id = short_id(&db);
        db.truncate_collection_as(&RequestContext::ambient(), "Article", None)
            .await
            .unwrap();

        db.delete_collection("Article").await.unwrap();
        db.drain_chunk_embeddings().await.unwrap();

        assert_eq!(notes(&db, id).await, 0);
        assert_eq!(provider.requests(), 0);
    })
    .unwrap()
}

/// How a client deletes `Article`, whose chunk collection goes with it.
#[derive(Clone, Copy, Debug)]
enum Delete {
    Name,
    Names { active_only: bool },
    Version,
    Versions,
    Patch,
    InTransaction,
}

const DELETES: [Delete; 7] = [
    Delete::Name,
    Delete::Names { active_only: true },
    Delete::Names { active_only: false },
    Delete::Version,
    Delete::Versions,
    Delete::Patch,
    Delete::InTransaction,
];

impl Delete {
    async fn run(
        self,
        db: &std::sync::Arc<db::DB<RegolithStore>>,
        runner: &super::embedding::Runner,
    ) {
        let context = RequestContext::ambient();
        let names = || vec!["Article".to_string(), CHUNKS.to_string()];
        let version = |name: &str| {
            let collection = db.get_collection(name).unwrap().unwrap();
            collection.version_id().to_string()
        };
        match self {
            Self::Name => db.delete_collection_as(&context, "Article").await.unwrap(),
            Self::Names { active_only } => db
                .delete_collections_as(&context, vec!["Article".into()], active_only)
                .await
                .unwrap(),
            Self::Version => db
                .delete_collection_version_as(&context, &version("Article"), &[])
                .await
                .unwrap(),
            Self::Versions => db
                .delete_collection_versions_batch_as(
                    &context,
                    vec![version("Article"), version(CHUNKS)],
                )
                .await
                .unwrap(),
            Self::Patch => db
                .patch_collection(
                    &context,
                    r#"[{"op": "remove", "path": "/Article"}, {"op": "remove", "path": "/Article__body_chunk"}]"#,
                    None,
                )
                .await
                .unwrap(),
            Self::InTransaction => {
                let txn = runner.begin_txn(false).await.unwrap();
                let context =
                    RequestContext::default().with_txn(Some(txn.as_str().parse().unwrap()));
                runner
                    .delete_collections_as(&context, names(), false)
                    .await
                    .unwrap();
                runner.commit_txn(&txn).await.unwrap();
            }
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.truncated")]
fn however_a_collection_is_deleted_its_notes_go() {
    workers::block_on(async {
        for delete in DELETES {
            let provider = Provider::start();
            let (db, runner) = setup(&provider.sdl("")).await;
            run(&runner, ADD).await;
            let id = short_id(&db);
            db.truncate_collection_as(&RequestContext::ambient(), "Article", None)
                .await
                .unwrap();
            assert_eq!(notes(&db, id).await, 2, "{delete:?}");

            delete.run(&db, &runner).await;
            db.drain_chunk_embeddings().await.unwrap();

            assert_eq!(notes(&db, id).await, 0, "{delete:?}");
            assert_eq!(provider.requests(), 0, "{delete:?}");
        }
    })
    .unwrap()
}

/// The background task is asked by the delete itself, so it needs no sweep.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.truncated")]
fn the_task_drops_the_notes_of_a_collection_deleted_in_any_way() {
    for delete in DELETES {
        let done = workers::spawn(
            Some(crate::common::worker_io::pool()),
            "test",
            move || async move {
                let provider = Provider::start();
                let options =
                    db::DbOptions::default().with_pool(crate::common::worker_io::pool().clone());
                let db = std::sync::Arc::new(
                    db::DB::with_options(RegolithStore::in_memory().unwrap(), options).unwrap(),
                );
                db.add_collection(&RequestContext::ambient(), &provider.sdl(""))
                    .await
                    .unwrap();
                let runner = super::embedding::runner(&db);
                let id = short_id(&db);
                let task = std::sync::Arc::clone(&db).start_owed_work();
                // Past the sweep at start, so only a request runs a pass.
                workers::sleep(std::time::Duration::from_millis(300))
                    .unwrap()
                    .await;
                let txn = db.new_txn(false).await.unwrap();
                for item in [1u64, 2] {
                    txn.datastore()
                        .unwrap()
                        .append(&chunk_embed_log(id), &item.to_be_bytes(), None)
                        .await
                        .unwrap();
                }
                txn.commit().await.unwrap();
                assert_eq!(notes(&db, id).await, 2, "{delete:?}");
                delete.run(&db, &runner).await;

                let start = std::time::Instant::now();
                while notes(&db, id).await > 0 && start.elapsed().as_secs() < 10 {
                    workers::sleep(std::time::Duration::from_millis(10))
                        .unwrap()
                        .await;
                }
                assert_eq!(notes(&db, id).await, 0, "{delete:?}");
                assert_eq!(provider.requests(), 0, "{delete:?}");
                task.abort();
            },
        )
        .unwrap();
        workers::block_on(done).unwrap().unwrap();
    }
}

/// A note appended by the transaction that deletes the collection lands with
/// the delete, after any truncate of the log it made.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.truncated")]
fn notes_of_the_transaction_that_deletes_the_collection_go() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("")).await;
        run(&runner, ADD).await;
        let id = short_id(&db);
        db.truncate_collection_as(&RequestContext::ambient(), "Article", None)
            .await
            .unwrap();
        let txn = runner.begin_txn(false).await.unwrap();
        let context = RequestContext::default().with_txn(Some(txn.as_str().parse().unwrap()));
        let response = runner
            .execute_in_txn(query::QueryRequest::new(ADD), &txn)
            .await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        let article = response.data.unwrap()["add_Article"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_string();
        runner
            .purge_by_doc_ids_as(
                &context,
                "Article",
                &[document::DocID::from_string(&article).unwrap()],
            )
            .await
            .unwrap();
        runner
            .delete_collections_as(&context, vec!["Article".into(), CHUNKS.into()], false)
            .await
            .unwrap();
        runner.commit_txn(&txn).await.unwrap();
        assert!(db.get_collection(CHUNKS).unwrap().is_none());
        assert_eq!(notes(&db, id).await, 4);

        db.drain_chunk_embeddings().await.unwrap();

        assert_eq!(notes(&db, id).await, 0);
        assert_eq!(provider.requests(), 0);
    })
    .unwrap()
}

/// The same schema added again has the old number and the old log. What it
/// owes from then on is its own, and the next pass leaves it alone.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.truncated")]
fn a_collection_that_comes_back_keeps_its_new_notes() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("")).await;
        run(&runner, ADD).await;
        let id = short_id(&db);
        db.truncate_collection_as(&RequestContext::ambient(), "Article", None)
            .await
            .unwrap();
        db.delete_collection("Article").await.unwrap();
        db.add_collection(&RequestContext::ambient(), &provider.sdl(""))
            .await
            .unwrap();
        assert_eq!(short_id(&db), id);
        run(&runner, ADD).await;

        db.drain_chunk_embeddings().await.unwrap();

        assert_eq!(notes(&db, id).await, 0);
        let chunks = run(&runner, "{ Article__body_chunk { body_v } }").await;
        let chunks = chunks[CHUNKS].as_array().unwrap().clone();
        assert_eq!(chunks.len(), 2);
        assert!(chunks.iter().all(|chunk| chunk["body_v"].is_array()));
    })
    .unwrap()
}

/// Rebuilding and backfilling indexes while chunks wait changes what they
/// are owed in no way, and the vectors land in the rebuilt index.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.index_rebuild")]
fn chunks_that_wait_while_their_indexes_are_rebuilt_get_their_vectors() {
    workers::block_on(async {
        let provider = Provider::start();
        let sdl = provider
            .sdl("title: String")
            .replace("title: String", "@index(vector: {dimensions: 2}) title: String");
        let (db, runner) = setup(&sdl).await;
        run(&runner, ADD).await;
        let id = short_id(&db);

        db.reindex_collection_with_migrations(CHUNKS).await.unwrap();
        db.rebuild_due_vector_indexes().await.unwrap();
        db.create_index(
            "Article",
            Some("by_title"),
            vec![schema::IndexedFieldDescription {
                name: "title".to_string(),
                descending: false,
            }],
            schema::IndexKind::Ordered(schema::OrderedIndexDescription { unique: false }),
        )
        .await
        .unwrap();

        assert_eq!(notes(&db, id).await, 2);
        assert_eq!(db.embedding_status(CHUNKS).await.unwrap().pending, 2);
        db.drain_chunk_embeddings().await.unwrap();
        db.reindex_collection_with_migrations(CHUNKS).await.unwrap();
        assert_eq!(notes(&db, id).await, 0);
        let found = run(
            &runner,
            "query { Article__body_chunk(order: {_alias: {sim: DESC}}, limit: 2) { sim: SIMILARITY(body_v: {vector: [1, 0]}) } }",
        )
        .await;
        assert_eq!(found[CHUNKS].as_array().unwrap().len(), 2, "{found}");
    })
    .unwrap()
}

/// An edit that keeps a chunk leaves a second note for it while it waits. The
/// model is asked for it once, and it gets one vector update.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.kept")]
fn a_chunk_owed_twice_is_embedded_once() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("")).await;
        let body = |first: usize| {
            let paragraphs: Vec<String> = (first..3)
                .map(|i| format!("Paragraph {i} tells a story of its own, and then it ends."))
                .collect();
            paragraphs.join("\\n\\n")
        };
        let added = run(
            &runner,
            &format!(r#"mutation {{ add_Article(input: {{body: "{}"}}) {{ _docID }} }}"#, body(1)),
        )
        .await;
        let article = added["add_Article"][0]["_docID"].as_str().unwrap();
        run(
            &runner,
            &format!(
                r#"mutation {{ update_Article(docID: "{article}", input: {{body: "{}"}}) {{ _docID }} }}"#,
                body(0)
            ),
        )
        .await;
        let id = short_id(&db);
        assert_eq!(notes(&db, id).await, 5);
        assert_eq!(db.embedding_status(CHUNKS).await.unwrap().pending, 3);

        db.drain_chunk_embeddings().await.unwrap();

        assert_eq!(notes(&db, id).await, 0);
        assert_eq!(provider.requests(), 1);
        let commits = run(
            &runner,
            r#"{ _commits(filter: {fieldName: {_eq: "body_v"}}) { docID } }"#,
        )
        .await;
        assert_eq!(commits["_commits"].as_array().unwrap().len(), 3, "{commits}");
    })
    .unwrap()
}

/// A failed statement of an explicit transaction takes its notes with it.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.transaction_statement")]
fn a_failed_statement_leaves_no_note() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("title: String @index(unique: true)")).await;
        let txn = runner.begin_txn(false).await.unwrap();
        let add = |titles: &[&str]| {
            let articles: Vec<String> = titles
                .iter()
                .map(|title| format!(r#"{{title: "{title}", body: "One paragraph of {title}."}}"#))
                .collect();
            query::QueryRequest::new(format!(
                "mutation {{ add_Article(input: [{}]) {{ _docID }} }}",
                articles.join(", ")
            ))
        };
        let first = runner.execute_in_txn(add(&["first"]), &txn).await;
        assert!(!first.has_errors(), "{:?}", first.errors);

        let twins = runner.execute_in_txn(add(&["same", "same"]), &txn).await;

        assert!(twins.has_errors());
        runner.commit_txn(&txn).await.unwrap();
        assert_eq!(notes(&db, short_id(&db)).await, 1);
        assert_eq!(db.embedding_status(CHUNKS).await.unwrap().pending, 1);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.truncated")]
fn a_purged_articles_notes_drain_without_the_model() {
    workers::block_on(async {
        let provider = Provider::start();
        let (db, runner) = setup(&provider.sdl("")).await;
        let added = run(&runner, ADD).await;
        let article = added["add_Article"][0]["_docID"].as_str().unwrap();
        let id = short_id(&db);

        db.purge_by_doc_ids(
            "Article",
            &[document::DocID::from_string(article).unwrap()],
            None,
        )
        .await
        .unwrap();

        assert_eq!(db.embedding_status(CHUNKS).await.unwrap().pending, 0);
        db.drain_chunk_embeddings().await.unwrap();
        assert_eq!(notes(&db, id).await, 0);
        assert_eq!(provider.requests(), 0);
    })
    .unwrap()
}
