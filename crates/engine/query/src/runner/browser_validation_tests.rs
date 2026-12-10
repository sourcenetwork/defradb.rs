use std::sync::Arc;

use serde_json::{json, Value};

use super::QueryRunner;
use crate::executor::{QueryExecutor, QueryRequest};
use crate::test_utils::MockFetcher;
use crate::{limits::QueryLimits, StaticCollectionProvider};

fn runner() -> QueryRunner<MockFetcher> {
    QueryRunner::with_provider(
        MockFetcher::new(),
        Arc::new(StaticCollectionProvider::new(vec![
            schema::CollectionVersion::new("User", "user", "user", vec![]),
        ])),
    )
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn documents_are_validated_before_inclusion_or_selection() {
    workers::block_on(async {
        let runner = runner();
        #[cfg(not(feature = "introspection"))]
        for query in ["{ __typename { bogus } }", "{ __typename(bogus: 1) }"] {
            let result = runner.execute(QueryRequest::new(query)).await;
            assert!(result.has_errors(), "{query}: {:?}", result.data);
        }
        for query in [
            "{ __typename ...Missing @skip(if: true) }",
            "{ __typename ... on User @skip(if: true) { __typename } }",
            "{ __typename ...Wrong @skip(if: true) } fragment Wrong on User { __typename }",
        ] {
            let result = runner.execute(QueryRequest::new(query)).await;
            assert!(result.has_errors(), "{query}: {:?}", result.data);
        }
        let result = runner
            .execute(
                QueryRequest::new("query A { __typename } query B { ...Missing }")
                    .with_operation_name("A"),
            )
            .await;
        assert!(result.has_errors(), "{:?}", result.data);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn known_fragment_types_in_unselected_operations_remain_valid() {
    workers::block_on(async {
        let runner = runner();
        for query in [
            "query A { __typename } query B { _commits { signature { ...S } } } fragment S on Signature { identity }",
            "query A { __typename } query B { User { ... on User { _docID } } }",
            "query A { __typename } query B { _commits { signature { ... on Signature { identity } } } }",
        ] {
        let result = runner.execute(
            QueryRequest::new(query)
                .with_operation_name("A"),
        ).await;
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(result.data, Some(json!({"__typename": "Query"})));
        }
    }).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn directive_defaults_do_not_replace_supplied_invalid_values() {
    workers::block_on(async {
        let runner = runner();
        let query = "query($skip: Boolean! = false) { __typename ...F @skip(if: $skip) } fragment F on Query { kind: __typename }";
        for value in [Value::Null, json!("bad"), json!(1), json!([]), json!({})] {
            let result = runner
                .execute(QueryRequest::new(query).with_variables(json!({"skip": value})))
                .await;
            assert!(result.has_errors(), "{:?}", result.data);
        }
        for (variables, expected) in [
            (json!({}), json!({"__typename": "Query", "kind": "Query"})),
            (json!({"skip": false}), json!({"__typename": "Query", "kind": "Query"})),
            (json!({"skip": true}), json!({"__typename": "Query"})),
        ] {
            let result = runner
                .execute(QueryRequest::new(query).with_variables(variables))
                .await;
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            assert_eq!(result.data, Some(expected));
        }
        #[cfg(not(feature = "introspection"))]
        {
            let query = "query($skip: Boolean! = false) { __typename @skip(if: $skip) }";
            for value in [Value::Null, json!("bad")] {
                let result = runner.execute(QueryRequest::new(query).with_variables(json!({"skip": value}))).await;
                assert!(result.has_errors(), "{:?}", result.data);
            }
            let result = runner.execute(QueryRequest::new(query)).await;
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            assert_eq!(result.data, Some(json!({"__typename": "Query"})));
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn skipped_fragments_do_not_hide_included_occurrences() {
    workers::block_on(async {
        let runner = runner();
        for query in [
            "{ __typename ...F @skip(if: true) ...F } fragment F on Query { kind: __typename }",
            "{ __typename ...F ...F @skip(if: true) } fragment F on Query { kind: __typename }",
            "{ __typename ...A ...B } fragment A on Query { ...F ...F } fragment B on Query { ...F } fragment F on Query { kind: __typename }",
        ] {
            let result = runner.execute(QueryRequest::new(query)).await;
            assert!(result.errors.is_empty(), "{query}: {:?}", result.errors);
            assert_eq!(result.data, Some(json!({"__typename": "Query", "kind": "Query"})));
        }
    }).unwrap();
}

#[test]
fn fragment_depth_is_independent_of_commit_field_nesting() {
    let mut query = "query($skip: Boolean! = false) { _commits {".to_string();
    for _ in 0..15 {
        query.push_str("heads {");
    }
    query.push_str("...F0");
    for _ in 0..17 {
        query.push('}');
    }
    for index in 0..18 {
        query.push_str(&format!(
            " fragment F{index} on Commit {{ ...F{} }}",
            index + 1
        ));
    }
    query.push_str(" fragment F18 on Commit { cid @skip(if: $skip) }");
    let document = graphql_parser::parse_query::<String>(&query).unwrap();
    let collections = [];
    crate::query_parse::variable_positions_disabled::check(
        &document,
        &collections,
        QueryLimits::default(),
    )
    .unwrap();
    #[cfg(feature = "introspection")]
    {
        let schema = super::introspection::build_introspection_schema(&collections).unwrap();
        crate::query_parse::variable_positions::check(&document, schema.registry()).unwrap();
    }
}
