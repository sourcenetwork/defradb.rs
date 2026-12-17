//! A misused `SIMILARITY` fails validation with Go's text wherever it is
//! selected: directly, in a fragment, under a relation, or in a mutation.

use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarArrayKind};

use crate::executor::{QueryExecutor, QueryRequest};
use crate::runner::QueryRunner;
use crate::test_utils::MockFetcher;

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
