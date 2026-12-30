use integration_test::actions::{AddCollection, AddDoc, PatchCollection, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.collection_version.patch.copy_field")]
fn copying_a_field_does_not_copy_existing_values() {
    let read = |fax: Option<&str>| Request {
        request: "{ Users { _docID name fax } }".into(),
        expected_data: json!({"Users":[{"_docID":m::r("ada"), "name":"Ada", "fax":fax}]}),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }.into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name":"Ada"})),
                common: Common { capture: captures([("ada", "/docID")]), ..Default::default() },
                ..Default::default()
            }.into(),
            PatchCollection {
                patch: r#"[
                    {"op":"copy", "from":"/Users/Fields/1", "path":"/Users/Fields/2"},
                    {"op":"replace", "path":"/Users/Fields/2/Name", "value":"fax"},
                    {"op":"remove", "path":"/Users/Fields/2/FieldID"}
                ]"#.into(),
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
