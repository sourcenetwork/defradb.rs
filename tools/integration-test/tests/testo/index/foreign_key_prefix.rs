//! A composite foreign-key index behaves like its single-field counterpart.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

fn relation_case(id: &'static str, many: bool, exhaustive: bool) {
    let relation = if many { "[Device]" } else { "Device" };
    let unique = if many { "" } else { "unique: true," };
    let query = if exhaustive {
        "query @exhaustive { User(order: {devices: {model: ASC}}) { name devices { model } } }"
    } else {
        "{ User(filter: {name: {_eq: \"John\"}}) { name devices { model } } }"
    };
    // An index on the ordered field makes the join read children first and scan for orphans.
    let model_index = if exhaustive { "@index" } else { "" };
    let device = if many {
        json!([{"model": "phone"}, {"model": "tablet"}])
    } else {
        json!({"model": "phone"})
    };
    let expected = if exhaustive {
        json!({"User": [
            {"name": "Jane", "devices": null},
            {"name": "John", "devices": device},
        ]})
    } else {
        json!({"User": [{"name": "John", "devices": device}]})
    };
    let mut actions = vec![
        AddCollection {
            sdl: format!(
                r#"type User {{ name: String devices: {relation} }}
                   type Device @index({unique} includes: [{{field: "_ownerID"}}, {{field: "model"}}]) {{
                           model: String {model_index} owner: User @primary
                       }}"#
            )
            .into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"name": "John"})),
            common: Common {
                capture: captures([("john", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"name": "Jane"})),
            common: Common {
                capture: captures([("jane", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Device".into(),
            doc_map: Some(json!({"model": "phone", "owner": m::r("john")})),
            ..Default::default()
        }
        .into(),
    ];
    if many {
        actions.push(
            AddDoc {
                collection: "Device".into(),
                doc_map: Some(json!({"model": "tablet", "owner": m::r("john")})),
                ..Default::default()
            }
            .into(),
        );
    }
    if !exhaustive {
        actions.push(
            AddDoc {
                collection: "Device".into(),
                doc_map: Some(json!({"model": "other", "owner": m::r("jane")})),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        Request {
            request: query.into(),
            expected_data: expected,
            common: Common {
                unordered_documents: if many {
                    vec!["/data/User/0/devices".into()]
                } else {
                    vec![]
                },
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id,
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.join.composite_fk")]
fn a_single_parent_uses_its_composite_fk_index() {
    relation_case(integration_test::scenario_id!(), true, false);
}

#[test]
#[mantra_macros::req_test("defra.query.join.composite_fk")]
fn a_secondary_one_to_one_uses_its_composite_fk_index() {
    relation_case(integration_test::scenario_id!(), false, false);
}

#[test]
#[mantra_macros::req_test("defra.query.join.composite_fk")]
fn an_exhaustive_join_keeps_only_real_orphans() {
    relation_case(integration_test::scenario_id!(), false, true);
}
