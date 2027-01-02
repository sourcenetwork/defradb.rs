use integration_test::actions::{AddCollection, AddDoc, GetCollections, PatchCollection, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.collection_version.patch.copy_field")]
fn copying_a_field_does_not_copy_existing_values() {
    check_copy(
        integration_test::scenario_id!(),
        r#"[
            {"op":"copy", "from":"/Users/Fields/1", "path":"/Users/Fields/3"},
            {"op":"replace", "path":"/Users/Fields/3/Name", "value":"fax"},
            {"op":"remove", "path":"/Users/Fields/3/FieldID"}
        ]"#,
    );
}

#[test]
#[mantra_macros::req_test("go.collection_version.patch.copy_field")]
fn a_copy_with_the_original_id_gets_independent_storage() {
    check_copy(
        integration_test::scenario_id!(),
        r#"[
            {"op":"copy", "from":"/Users/Fields/1", "path":"/Users/Fields/3"},
            {"op":"replace", "path":"/Users/Fields/3/Name", "value":"fax"}
        ]"#,
    );
}

fn check_copy(id: &'static str, patch: &'static str) {
    let read = |fax: Option<&str>| Request {
        request: "{ Users { _docID name fax } }".into(),
        expected_data: json!({"Users": m::unordered(json!([
            {"_docID": m::r("ada"), "name": "Ada", "fax": fax},
            {"_docID": m::r("unnamed"), "name": null, "fax": null}
        ]))}),
        ..Default::default()
    };
    TestCase {
        id,
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Users { name: String tag: Int }".into(),
                ..Default::default()
            }.into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name":"Ada"})),
                common: Common { capture: captures([("ada", "/docID")]), ..Default::default() },
                ..Default::default()
            }.into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"tag":1})),
                common: Common { capture: captures([("unnamed", "/docID")]), ..Default::default() },
                ..Default::default()
            }.into(),
            GetCollections {
                filtered: true,
                common: Common {
                    capture: captures([("original", "/collections/0/Fields/1/FieldID")]),
                    ..Default::default()
                },
                ..Default::default()
            }.into(),
            PatchCollection {
                patch: patch.into(),
                ..Default::default()
            }.into(),
            GetCollections {
                filtered: true,
                expected_data: json!({"collections": [m::object(json!({
                    "Name": "Users",
                    "Fields": [
                        m::object(json!({"Name": "_docID"})),
                        m::object(json!({"Name": "name", "FieldID": m::all(json!([
                            m::nonempty_string(), m::r("original")
                        ]))})),
                        m::object(json!({"Name": "tag"})),
                        m::object(json!({"Name": "fax", "FieldID": m::all(json!([
                            m::nonempty_string(), m::not(m::r("original"))
                        ]))})),
                    ]
                }))]}),
                ..Default::default()
            }.into(),
            read(None).into(),
            Request {
                request: r#"mutation($ids: [ID!]!) { update_Users(docID: $ids, input: {fax: "123"}) { _docID } }"#.into(),
                variables: Some(json!({"ids":[m::r("ada")]})),
                expected_data: json!({"update_Users":[{"_docID":m::r("ada")}]}),
                ..Default::default()
            }.into(),
            read(Some("123")).into(),
        ])
    }.execute();
}
