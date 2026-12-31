//! A field of a collection is named by a GraphQL name: a patch that adds one
//! named otherwise fails whole (`go.collection_version.patch.add_field.validation`).

use integration_test::actions::{AddCollection, AddDoc, AddView, PatchCollection, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn collection_version_patch_add_field_name_is_not_a_graphql_name() {
    let name = "nick } other { _docID";
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: json!([{
                    "op": "add",
                    "path": "/Users/Fields/-",
                    "value": {"Name": name, "Kind": 11}
                }])
                .to_string()
                .into(),
                expected_error: Some(format!(
                    r#"Names must match /^[_a-zA-Z][_a-zA-Z0-9]*$/ but "{name}" does not."#
                )),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({ "Users": [] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn collection_version_patch_view_source_query_name_is_not_a_graphql_name() {
    let alias = "x } other: Users { name";
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Users { name }".into(),
                sdl: "type View @materialized(if: false) { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Shahzad" })),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: json!([{
                    "op": "replace",
                    "path": "/View/Query/Query",
                    "value": {"Name": "Users", "Fields": [{"Name": "name", "Alias": alias}]}
                }])
                .to_string()
                .into(),
                expected_error: Some(format!(
                    r#"Names must match /^[_a-zA-Z][_a-zA-Z0-9]*$/ but "{alias}" does not."#
                )),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { View { name } }".into(),
                expected_data: json!({ "View": [{ "name": "Shahzad" }] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
