//! Reading chunks through GraphQL. A chunk is visible only while its parent's
//! current text uses it.

use std::sync::Arc;

use db::chunk::split::split;
use db::{AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher};
use query::{QueryExecutor, QueryRequest, QueryRunner};
use serde_json::Value;

use super::sync::CONFIG;
use crate::common::fixture::make_test_db_with_bus;

type Runner = QueryRunner<LensedAutoCommitFetcher, DbTransactionRegistry>;

const SDL: &str = r#"
    type Article {
        title: String
        body: String @chunk(maxChars: 64)
    }
"#;

async fn runner_for_sdl(sdl: &str) -> (Runner, impl Sized) {
    let (db, bus) = make_test_db_with_bus().await;
    db.add_collection(&defra_core::RequestContext::ambient(), sdl)
        .await
        .unwrap();
    let runner = QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(&db)),
        DbCollectionProvider::new_arc(Arc::clone(&db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(&db))),
    )
    .with_mutator(Arc::new(AutoCommitMutator::new(Arc::clone(&db))));
    (runner, (db, bus))
}

async fn runner() -> (Runner, impl Sized) {
    runner_for_sdl(SDL).await
}

async fn run(runner: &Runner, query: &str) -> Value {
    let response = runner.execute(QueryRequest::new(query)).await;
    assert!(!response.has_errors(), "{:?}", response.errors);
    response.data.expect("data")
}

fn paragraphs(n: usize, word: &str) -> String {
    (0..n)
        .map(|i| format!("Paragraph {i} is about {word} and nothing else."))
        .collect::<Vec<_>>()
        .join("\\n\\n")
}

async fn create(runner: &Runner, body: &str) -> String {
    let data = run(
        runner,
        &format!(
            r#"mutation {{ add_Article(input: {{title: "t", body: "{body}"}}) {{ _docID }} }}"#
        ),
    )
    .await;
    data["add_Article"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn create_with_kind(runner: &Runner, kind: &str, body: &str) -> String {
    let data = run(
        runner,
        &format!(
            r#"mutation {{ add_Article(input: {{kind: "{kind}", body: "{body}"}}) {{ _docID }} }}"#
        ),
    )
    .await;
    data["add_Article"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn chunk_hashes(runner: &Runner) -> Vec<String> {
    let data = run(runner, "query { Article__body_chunk { hash } }").await;
    let mut hashes: Vec<String> = data["Article__body_chunk"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["hash"].as_str().unwrap().to_string())
        .collect();
    hashes.sort();
    hashes
}

async fn listed(runner: &Runner, doc_id: &str) -> Vec<String> {
    let data = run(
        runner,
        &format!(r#"query {{ Article(docID: "{doc_id}") {{ body }} }}"#),
    )
    .await;
    let text = data["Article"][0]["body"].as_str().unwrap();
    let mut list: Vec<String> = split(text, &CONFIG)
        .into_iter()
        .map(|chunk| chunk.hash)
        .collect();
    list.sort();
    list.dedup();
    list
}

#[test]
fn chunks_are_listed_by_their_parent_and_readable() {
    workers::block_on(async {
        let (runner, _keep) = runner().await;
        let rivers = create(&runner, &paragraphs(6, "rivers")).await;
        let lakes = create(&runner, &paragraphs(6, "lakes")).await;

        let data = run(
            &runner,
            "query { Article__body_chunk { _sourceID source { title } hash } }",
        )
        .await;
        let chunks = data["Article__body_chunk"].as_array().unwrap();
        let mut expected_total = 0;
        for parent in [rivers, lakes] {
            let expected = listed(&runner, &parent).await;
            assert!(expected.len() > 1, "exercise the parent-wide index read");
            expected_total += expected.len();
            let mut hashes: Vec<_> = chunks
                .iter()
                .filter(|chunk| chunk["_sourceID"] == parent.as_str())
                .map(|chunk| {
                    assert_eq!(chunk["source"]["title"], "t");
                    chunk["hash"].as_str().unwrap().to_owned()
                })
                .collect();
            hashes.sort_unstable();
            assert_eq!(hashes, expected);
        }
        assert_eq!(chunks.len(), expected_total);
    })
    .unwrap()
}

#[test]
fn superseded_chunks_are_hidden() {
    workers::block_on(async {
        let (runner, _keep) = runner().await;
        let doc_id = create(&runner, &paragraphs(6, "rivers")).await;
        run(
            &runner,
            &format!(
                r#"mutation {{ update_Article(docID: "{doc_id}", input: {{body: "{}"}}) {{ _docID }} }}"#,
                paragraphs(3, "mountains")
            ),
        )
        .await;

        assert_eq!(chunk_hashes(&runner).await, listed(&runner, &doc_id).await);
    })
    .unwrap()
}

#[test]
fn a_deleted_parent_leaves_no_readable_chunk_or_commit() {
    workers::block_on(async {
        let (runner, _keep) = runner().await;
        let doc_id = create(&runner, &paragraphs(4, "rivers")).await;
        let data = run(&runner, "query { Article__body_chunk { _docID } }").await;
        let chunk_id = data["Article__body_chunk"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_string();

        run(
            &runner,
            &format!(r#"mutation {{ delete_Article(docID: "{doc_id}") {{ _docID }} }}"#),
        )
        .await;

        assert!(chunk_hashes(&runner).await.is_empty());
        let commits = run(
            &runner,
            &format!(r#"query {{ _commits(docID: "{chunk_id}") {{ cid }} }}"#),
        )
        .await;
        assert_eq!(commits["_commits"], serde_json::json!([]));
    })
    .unwrap()
}

#[test]
fn generated_mutations_are_refused() {
    workers::block_on(async {
        let (runner, _keep) = runner().await;
        let response = runner
            .execute(QueryRequest::new(
                r#"mutation { add_Article__body_chunk(input: {text: "x"}) { _docID } }"#,
            ))
            .await;
        assert!(response.has_errors());
    })
    .unwrap()
}

#[test]
fn a_repeated_chunk_read_reuses_the_parent_cut() {
    workers::block_on(async {
        let (runner, _db) = runner().await;
        create(&runner, &paragraphs(4, "rivers")).await;

        // Through the plan gate.
        chunk_hashes(&runner).await;
        let first = runner.chunk_cut_stats();
        chunk_hashes(&runner).await;
        let second = runner.chunk_cut_stats();
        assert_eq!(second.misses, first.misses, "{first:?} then {second:?}");
        assert!(second.hits > first.hits, "{first:?} then {second:?}");

        // Through `chunk_readable`, which decides the chunk commits a commit query lists.
        let data = run(&runner, "query { _commits { cid } }").await;
        assert!(!data["_commits"].as_array().unwrap().is_empty());
        let third = runner.chunk_cut_stats();
        assert_eq!(third.misses, second.misses, "{second:?} then {third:?}");
        assert!(third.hits > second.hits, "{second:?} then {third:?}");
    })
    .unwrap();
}

#[test]
fn request_runners_share_the_parent_cut() {
    workers::block_on(async {
        let (runner, _db) = runner().await;
        create(&runner, &paragraphs(4, "rivers")).await;

        chunk_hashes(&runner).await;
        let first = runner.chunk_cut_stats();
        let request_runner = runner.for_request(defra_core::RequestContext::ambient());
        chunk_hashes(&request_runner).await;
        let second = request_runner.chunk_cut_stats();

        assert_eq!(second.misses, first.misses, "{first:?} then {second:?}");
        assert!(second.hits > first.hits, "{first:?} then {second:?}");
    })
    .unwrap();
}

#[test]
fn source_filters_use_the_chunk_source_index() {
    workers::block_on(async {
        let (runner, _keep) = runner_for_sdl(
            r#"type Article {
                kind: String @index
                body: String @chunk(maxChars: 64)
            }"#,
        )
        .await;
        let public = create_with_kind(&runner, "public", &paragraphs(3, "rivers")).await;
        create_with_kind(&runner, "secret", &paragraphs(2, "lakes")).await;

        let query = format!(
            r#"query {{ Article__body_chunk(filter: {{source: {{_docID: {{_in: ["{public}"]}}}}}}) {{ _docID }} }}"#
        );
        let data = run(&runner, &query).await;
        assert_eq!(data["Article__body_chunk"].as_array().unwrap().len(), 3);

        let plan = run(
            &runner,
            &format!("query @explain(type: execute) {{ Article__body_chunk(filter: {{source: {{_docID: {{_in: [\"{public}\"]}}}}}}) {{ _docID }} }}"),
        )
        .await;
        let plan_text = plan.to_string();
        assert!(
            plan_text.contains("Article__body_chunk__sourceID_ASC"),
            "{plan}"
        );
        assert!(!plan_text.contains("typeJoinOne"), "{plan}");

        let by_kind = run(
            &runner,
            r#"query { Article__body_chunk(filter: {source: {kind: {_eq: "public"}}}) { _docID } }"#,
        )
        .await;
        assert_eq!(by_kind["Article__body_chunk"].as_array().unwrap().len(), 3);
    })
    .unwrap();
}
