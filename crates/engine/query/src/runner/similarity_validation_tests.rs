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

#[test]
fn a_commits_subscription_opens_without_a_collection_lookup() {
    let runner = QueryRunner::new(MockFetcher::new(), collections());
    let request = QueryRequest::new("subscription { _commits { cid } }");
    assert!(
        workers::block_on(runner.validate_subscription_request(&request))
            .unwrap()
            .is_ok()
    );
}

#[test]
fn a_nested_graph_only_subscription_is_refused_before_opening() {
    let collections = crate::parse_sdl(
        r#"type Series {
            name: String
            articles: [User] @relation(name: "series_users")
        }
        type User {
            name: String
            series: Series @relation(name: "series_users")
            vector: [Float32!] @index(vector: {
                dimensions: 2,
                diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}
            })
        }"#,
    )
    .unwrap();
    let runner = QueryRunner::new(MockFetcher::new(), collections);
    let request = QueryRequest::new(
        "subscription { Series { articles(order: {_alias: {sim: DESC}}, limit: 1) { \
         name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } } }",
    );
    let error = workers::block_on(runner.validate_subscription_request(&request))
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("includePending: false"));
}
