//! A misused `SIMILARITY` fails validation with Go's text wherever it is
//! selected: directly, in a fragment, under a relation, or in a mutation.

use std::sync::Arc;

use async_trait::async_trait;
use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarArrayKind};

use crate::access_hooks::{ReadRequest, ReadValidator};
use crate::doc_stream::DocStream;
use crate::error::Result;
use crate::executor::{QueryExecutor, QueryRequest};
use crate::fetcher::{DocFetcher, FetchByIdsResult};
use crate::runner::QueryRunner;
use crate::test_utils::MockFetcher;
use document::Document;

fn collections() -> Vec<CollectionVersion> {
    let users = CollectionVersion::new(
        "User",
        "v1",
        "coll-user",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::LwwRegister),
            FieldDescription::new("2", "name", FieldKind::string(), CType::LwwRegister),
            FieldDescription::new(
                "3",
                "pets",
                FieldKind::ScalarArray(ScalarArrayKind::StringArray),
                CType::LwwRegister,
            ),
            FieldDescription::new(
                "4",
                "points",
                FieldKind::ScalarArray(ScalarArrayKind::Float64Array),
                CType::LwwRegister,
            ),
            FieldDescription::new(
                "5",
                "books",
                FieldKind::Relation {
                    collection_id: "coll-book".into(),
                    is_array: true,
                },
                CType::None,
            ),
        ],
    );
    let books = CollectionVersion::new(
        "Book",
        "v1",
        "coll-book",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::LwwRegister),
            FieldDescription::new(
                "2",
                "tags",
                FieldKind::ScalarArray(ScalarArrayKind::StringArray),
                CType::LwwRegister,
            ),
        ],
    );
    vec![users, books]
}

fn errors(query: &str) -> Vec<String> {
    workers::block_on(async {
        let runner = QueryRunner::new(MockFetcher::new(), collections());
        let response = runner.execute(QueryRequest::new(query)).await;
        response.errors.into_iter().map(|e| e.message).collect()
    })
    .unwrap()
}

const PETS: &str = "similarity can only target a numeric array field. Field: pets, Type: [String!]";

#[test]
fn similarity_without_argument_names_the_missing_target() {
    assert_eq!(
        errors("query { User { SIMILARITY } }"),
        ["similarity requires a target field argument"]
    );
}

#[test]
fn similarity_on_non_vector_field_fails_like_go() {
    assert_eq!(
        errors("query { User { name SIMILARITY(pets: {vector: [1.1, 1.2]}) } }"),
        [PETS]
    );
    assert_eq!(
        errors("query { User { ... on User { SIMILARITY(pets: {vector: [1.1]}) } } }"),
        [PETS]
    );
}

#[test]
fn similarity_in_a_fragment_under_a_relation_fails_like_go() {
    assert_eq!(
        errors(
            "query { User { books { ...similarity } } } \
             fragment similarity on Book { SIMILARITY(tags: {vector: [1.1]}) }"
        ),
        ["similarity can only target a numeric array field. Field: tags, Type: [String!]"]
    );
}

#[test]
fn similarity_in_a_mutation_selection_fails_like_go() {
    assert_eq!(
        errors(
            r#"mutation { add_User(input: {name: "John"}) { SIMILARITY(pets: {vector: [1.1, 1.2, 0.9]}) } }"#
        ),
        [PETS]
    );
}

#[test]
fn similarity_on_unknown_field_keeps_unknown_argument_error() {
    let errors = errors("query { User { SIMILARITY(nope: {vector: [1.1]}) } }");
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0].contains("Unknown argument \"nope\""),
        "{errors:?}"
    );
}

#[test]
fn similarity_on_vector_field_passes_validation() {
    for selector in [
        "SIMILARITY(points: {vector: [1.1]})",
        "SIMILARITY(points: {vector: [1.1], includePending: false})",
    ] {
        assert!(errors(&format!("query {{ User {{ {selector} }} }}")).is_empty());
    }
}

#[test]
fn graph_only_subscription_on_a_diskann_index_is_refused_before_opening() {
    let collections = crate::parse_sdl(
        r#"type User {
            name: String
            vector: [Float32!] @index(vector: {
                dimensions: 2,
                diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}
            })
        }"#,
    )
    .unwrap();
    let runner = QueryRunner::new(MockFetcher::new(), collections);
    let request = QueryRequest::new(
        "subscription { User(order: {_alias: {sim: DESC}}, limit: 1) { \
         name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } }",
    );
    let error = workers::block_on(runner.validate_subscription_request(&request))
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("includePending: false"));
}

/// A `_group` is a virtual field, not in the collection's schema, so resolving
/// it as a relation skipped the whole group; its members are the parent
/// collection's documents, and a chunk collection's `_group` can carry the
/// graph-only similarity the open check has to refuse.
#[test]
fn a_graph_only_selection_under_a_group_is_refused_before_opening() {
    let collections = crate::parse_sdl(
        r#"type Article {
            title: String
            body: String @chunk(maxChars: 64)
            body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m")
                @index(vector: {
                    dimensions: 3,
                    diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}
                })
        }"#,
    )
    .unwrap();
    let chunk = collections
        .iter()
        .find(|collection| collection.chunk_of.is_some())
        .expect("the chunk collection")
        .name
        .clone();
    let runner = QueryRunner::new(MockFetcher::new(), collections);
    let request = QueryRequest::new(format!(
        "subscription {{ {chunk}(groupBy: [_sourceID], limit: 2) {{ _sourceID \
             GROUP(limit: 2, order: {{_alias: {{score: DESC}}}}) {{ \
             text score: SIMILARITY(body_v: {{vector: [1, 0, 0], includePending: false}}) }} }} }}"
    ));
    let error = workers::block_on(runner.validate_subscription_request(&request))
        .unwrap()
        .unwrap_err();
    assert!(
        error.to_string().contains("includePending: false"),
        "{error}"
    );
}

/// A `_join` names its target collection outright and is no relation field of
/// the parent, so the open check has to take the target from the join itself;
/// resolving it as a relation skipped the whole nested selection.
#[test]
fn a_graph_only_selection_under_a_join_target_is_refused_before_opening() {
    let collections = crate::parse_sdl(
        r#"type User {
            name: String
            books: [Book]
        }
        type Book {
            name: String
            vector: [Float32!] @index(vector: {
                dimensions: 2,
                diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}
            })
        }"#,
    )
    .unwrap();
    let runner = QueryRunner::new(MockFetcher::new(), collections);
    let request = QueryRequest::new(
        "subscription { User { _join(collection: \"Book\", on: {name: \"name\"}) { \
         sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } } }",
    );
    let error = workers::block_on(runner.validate_subscription_request(&request))
        .unwrap()
        .unwrap_err();
    assert!(
        error.to_string().contains("includePending: false"),
        "{error}"
    );
}

/// The same join with no opt-out opens: nothing is left out.
#[test]
fn a_join_target_selected_with_pending_writes_is_not_refused() {
    let collections = crate::parse_sdl(
        r#"type User {
            name: String
            books: [Book]
        }
        type Book {
            name: String
            vector: [Float32!] @index(vector: {
                dimensions: 2,
                diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}
            })
        }"#,
    )
    .unwrap();
    let runner = QueryRunner::new(MockFetcher::new(), collections);
    let request = QueryRequest::new(
        "subscription { User { _join(collection: \"Book\", on: {name: \"name\"}) { \
         sim: SIMILARITY(vector: {vector: [1, 0]}) } } }",
    );
    workers::block_on(runner.validate_subscription_request(&request))
        .unwrap()
        .unwrap();
}

/// A fetcher that can search vectors. A refused query never reads through it,
/// so a call here means the refusal did not fire.
struct VectorMock;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for VectorMock {
    async fn get_all(&self, _: &str) -> Result<Vec<Document>> {
        Err(crate::error::QueryError::execution(
            "a refused similarity query reads nothing",
        ))
    }

    async fn stream_by_doc_short_ids(
        &self,
        _: &str,
        _: &[u64],
        _: bool,
    ) -> Result<Box<dyn DocStream>> {
        Err(crate::error::QueryError::execution(
            "a refused similarity query reads nothing",
        ))
    }

    async fn stream_all_with_deleted(&self, _: &str, _: bool) -> Result<Box<dyn DocStream>> {
        Err(crate::error::QueryError::execution(
            "a refused similarity query reads nothing",
        ))
    }

    async fn get_by_ids(&self, _: &str, _: &[String]) -> Result<FetchByIdsResult> {
        Err(crate::error::QueryError::execution(
            "a refused similarity query reads nothing",
        ))
    }

    async fn get_by_field_value(&self, _: &str, _: &str, _: &str) -> Result<Vec<Document>> {
        Err(crate::error::QueryError::execution(
            "a refused similarity query reads nothing",
        ))
    }

    fn supports_vector_search(&self) -> bool {
        true
    }

    async fn vector_search(
        &self,
        _: &str,
        _: u32,
        _: &[f64],
        _: usize,
        _: Option<usize>,
        _: bool,
    ) -> Result<crate::fetcher::VectorCandidates> {
        Err(crate::error::QueryError::execution(
            "the vector index answers no graph-only query here",
        ))
    }
}

/// An app read validator that governs one collection.
struct Governs(&'static str);

#[async_trait]
impl ReadValidator for Governs {
    fn governs(&self, collection: &CollectionVersion) -> bool {
        collection.name == self.0
    }

    async fn may_read(&self, _: &ReadRequest<'_>) -> Result<bool> {
        Ok(true)
    }
}

/// The messages `runner` answers `query` with.
fn errors_on(runner: &QueryRunner, query: &str) -> Vec<String> {
    workers::block_on(async {
        runner
            .execute(QueryRequest::new(query))
            .await
            .errors
            .into_iter()
            .map(|error| error.message)
            .collect()
    })
    .unwrap()
}

/// The query `query` as an `@explain` of `mode`.
fn explained(query: &str, mode: &str) -> String {
    query.replacen("query {", &format!("query @explain(type: {mode}) {{"), 1)
}

/// `runner` refuses `query` the same way whether it is run, or only explained
/// in any of the three static modes. A plan a run refuses is never reported as
/// one a run accepts.
fn refused_alike_by_every_static_explain(runner: &QueryRunner, query: &str) {
    let plain = errors_on(runner, query);
    assert!(
        plain
            .iter()
            .any(|error| error.contains("includePending: false")),
        "the run refuses a graph-only query the index does not answer: {plain:?}"
    );
    for mode in ["simple", "debug", "predict"] {
        let modes = errors_on(runner, &explained(query, mode));
        assert_eq!(modes, plain, "@explain(type: {mode})");
    }
}

/// A protected collection keeps a chunked ranking off its chunk index, so the
/// graph-only query is refused. A static explain plans under the same access
/// settings as the run, so it refuses the same query with the same text.
const CHUNK_POLICY_SDL: &str = r#"type Article @policy(id: "p1", resource: "articles") {
    title: String
    body: String @chunk(maxChars: 64)
    body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m")
        @index(vector: {dimensions: 3, diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}})
}"#;

const CHUNK_RANKING: &str = r#"query { Article(order: {_alias: {sim: DESC}}, limit: 2) {
    sim: SIMILARITY(body_v: {vector: [1, 0, 0], includePending: false})
} }"#;

#[test]
fn a_policy_gated_chunk_ranking_is_refused_by_every_static_explain() {
    let runner = QueryRunner::new(VectorMock, crate::parse_sdl(CHUNK_POLICY_SDL).unwrap());
    refused_alike_by_every_static_explain(&runner, CHUNK_RANKING);
}

#[test]
fn an_app_read_validated_chunk_ranking_is_refused_by_every_static_explain() {
    let runner = QueryRunner::new(VectorMock, crate::parse_sdl(CHUNK_POLICY_SDL).unwrap())
        .with_read_validator(Arc::new(Governs("Article")));
    refused_alike_by_every_static_explain(&runner, CHUNK_RANKING);
}

/// A parent with a one-to-many relation to the collection carrying the index.
const PARENT_BOOKS_SDL: &str = r#"type User {
    name: String
    books: [Book]
}

type Book {
    name: String
    author: User
    vector: [Float32!] @index(vector: {dimensions: 2, diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}})
}"#;

/// A child's graph-only similarity on a relation the parent reaches.
const CHILD_GRAPH_ONLY: &str = r#"query { User {
    name
    books(order: {_alias: {sim: DESC}}, limit: 1) {
        name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false})
    }
} }"#;

/// Routing a child through its vector index would hide the child's own read
/// validator, so the child is declined and refused; every static explain
/// refuses it too, rather than reporting the routed plan the run will not use.
#[test]
fn a_child_under_an_app_read_validator_is_refused_by_every_static_explain() {
    let runner = QueryRunner::new(VectorMock, crate::parse_sdl(PARENT_BOOKS_SDL).unwrap())
        .with_read_validator(Arc::new(Governs("Book")));
    refused_alike_by_every_static_explain(&runner, CHILD_GRAPH_ONLY);
}
