use integration_test::actions::{
    AddCollection, AddDoc, GetCollections, NewNode, PatchCollection, Request, Restart,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

pub(super) fn whole_version(flag: bool) -> Text {
    whole_version_after(flag, "")
}

pub(super) fn whole_version_after(flag: bool, prefix: &str) -> Text {
    Text::concat([
        Text::from("["),
        Text::from(prefix),
        Text::from(r#"{"op":"replace","path":"/User","value":{"Name":"User","VersionID":""#),
        Text::reference("version"),
        Text::from(r#"","CollectionID":""#),
        Text::reference("collection"),
        Text::from(r#"","Fields":[{"FieldID":""#),
        Text::reference("docid"),
        Text::from(r#"","Name":"_docID","Kind":1,"Typ":0},{"FieldID":""#),
        Text::reference("name"),
        Text::from(format!(
            r#"","Name":"name","Kind":11,"Typ":1}}],"IsActive":true,"IsMaterialized":true,"DocIDBitmap":{flag}}}}}]"#
        )),
    ])
}

fn count(value: u64) -> testo::action::ActionInstance<integration_test::actions::Actions> {
    Request {
        request: "query { COUNT(User: {}) }".into(),
        expected_data: json!({"COUNT": value}),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn whole_version_disable_then_enable_never_reuses_a_stale_bitmap() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            NewNode {
                database_dir: Some("".into()),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type User @docIDBitmap { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"name":"alice"})),
                ..Default::default()
            }
            .into(),
            count(1),
            GetCollections {
                collection_name: Some("User".into()),
                common: Common {
                    capture: captures([
                        ("version", "/collections/0/VersionID"),
                        ("collection", "/collections/0/CollectionID"),
                        ("docid", "/collections/0/Fields/0/FieldID"),
                        ("name", "/collections/0/Fields/1/FieldID"),
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: whole_version(false),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"name":"bob"})),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{"op":"add","path":"/User/DocIDBitmap","value":true}]"#.into(),
                ..Default::default()
            }
            .into(),
            count(2),
            Restart::default().into(),
            count(2),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"name":"carol"})),
                ..Default::default()
            }
            .into(),
            count(3),
        ],
        ..Default::default()
    }
    .execute();
}
