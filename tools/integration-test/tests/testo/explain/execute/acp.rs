use integration_test::actions::{AddCollection, AddDACPolicy, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::acp_support::{private_collection, private_doc, private_policy};

#[test]
#[mantra_macros::req_test("defra.explain.execute.permission")]
fn execute_explain_counts_only_documents_the_caller_may_read() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddDACPolicy {
                policy: r#"
name: Private rows
resources:
  - name: users
    relations:
      - name: reader
        types: [actor]
    permissions:
      - name: read
        expr: reader
      - name: share
        expr: reader
      - name: decrypt
        expr: reader
      - name: finalize
      - name: create
        expr: reader
      - name: update
        expr: reader
      - name: delete
"#
                .into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from("type Users @policy(id: \""),
                    Text::reference("policy"),
                    Text::from("\", resource: \"users\") { name: String }"),
                ]),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "secret" })),
                common: Common {
                    identity_seed: Some(1),
                    retry: true,
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query @explain(type: execute) { Users { name } }".into(),
                expected_data: json!(m::explain_scan(json!({
                    "filterMatches": 0,
                    "docFetches": 0,
                    "fieldFetches": 0,
                    "iterations": 1,
                    "indexFetches": 0,
                    "sizeOfResult": 1,
                }))),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.explain.execute.permission")]
fn execute_explain_filtered_empty_keeps_the_scan_counters() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            private_policy().into(),
            private_collection().into(),
            private_doc("secret", "secret").into(),
            Request {
                request:
                    "query @explain(type: execute) { Users(filter: {name: {_eq: \"none\"}}) { name } }"
                        .into(),
                expected_data: json!(m::explain_scan(json!({
                    "filterMatches": 0,
                    "docFetches": 1,
                    "fieldFetches": 1,
                    "iterations": 1,
                    "indexFetches": 0,
                    "sizeOfResult": 1,
                }))),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
