//! Port of Go `tests/integration/collection_version/updates/add/field/kind/blob_test.go`.
//!
//! Go lets a collection patch add a `Blob` field with no piece settings, by name
//! or by the kind's numeric ID. Here a `Blob` field always states how it is cut,
//! so the patch is refused and the collection is left as it was
//! (`.github/testo/divergences.txt`).

use integration_test::actions::{Actions, AddCollection, AddDoc, PatchCollection, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

/// Why the patch adding `Users.foo` as a `Blob` is refused.
const REFUSED: &str = "@pieces is required on a Blob field. Field: Users.foo";

/// `Users` with a `name`, the patch adding `foo` as a `Blob`, and a query
/// showing the collection still answers and has no `foo`.
///
/// Go's `Kind: "Blob"` is the nillable blob, kind 13, and Go's `Kind: 13` is
/// the same one named numerically; `doc` adds a document before the reading
/// query.
fn case(id: &'static str, kind: &str, doc: Option<&str>) -> TestCase {
    let patch = format!(
        r#"[{{ "op": "add", "path": "/Users/Fields/-", "value": {{"Name": "foo", "Kind": {kind}}} }}]"#
    );
    let mut actions: Vec<Actions> = vec![
        AddCollection {
            sdl: r#"
                type Users {
                    name: String
                }
            "#
            .into(),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: patch.into(),
            expected_error: Some(REFUSED.into()),
            ..Default::default()
        }
        .into(),
    ];
    if let Some(name) = doc {
        actions.push(
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": name })),
                ..Default::default()
            }
            .into(),
        );
    }
    let rows: Vec<serde_json::Value> = doc
        .into_iter()
        .map(|name| json!({ "name": name }))
        .collect();
    actions.push(
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": rows }),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.kind.blob_json")]
fn collection_version_updates_add_field_kind_blob() {
    case(integration_test::scenario_id!(), "13", None).execute();
}

#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.kind.blob_json")]
fn collection_version_updates_add_field_kind_blob_with_add() {
    case(integration_test::scenario_id!(), "13", Some("John")).execute();
}

#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.kind.blob_json")]
fn collection_version_updates_add_field_kind_blob_substitution_with_add() {
    case(integration_test::scenario_id!(), "\"Blob\"", Some("John")).execute();
}
