use integration_test::actions::{
    AddCollection, AddDoc, DeleteCollection, GetCollections, NewNode, PatchCollection, Request,
    Restart,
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

/// Deleting a patched collection leaves its older versions, and adding it
/// again reuses their root: the flag of the collection added again holds for
/// all of them, and nothing of the old bitmap answers a count.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn a_collection_added_again_gives_every_version_its_flag() {
    let flagged = "type User @docIDBitmap { name: String }";
    let plain = "type User { name: String }";
    for (first, again) in [(flagged, plain), (plain, flagged)] {
        let add_collection = |sdl: &str| {
            AddCollection {
                sdl: sdl.into(),
                ..Default::default()
            }
            .into()
        };
        let add_field = |collection: &str, field: &str| {
            PatchCollection {
                patch: format!(
                    r#"[{{"op":"add","path":"/{collection}/Fields/-","value":{{"Name":"{field}","Kind":"Int"}}}}]"#
                )
                .into(),
                ..Default::default()
            }
            .into()
        };
        TestCase {
            id: integration_test::scenario_id!(),
            client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
            actions: vec![
                NewNode {
                    database_dir: Some("".into()),
                    ..Default::default()
                }
                .into(),
                add_collection("type Other { name: String }"),
                add_collection(first),
                add_field("User", "age"),
                add_field("User", "size"),
                DeleteCollection {
                    names: vec!["User".into()],
                    // The older versions stay, and with them the root.
                    active_only: true,
                    ..Default::default()
                }
                .into(),
                add_collection(again),
                // Refused if two versions of the root disagree on the flag.
                add_field("Other", "age"),
                AddDoc {
                    collection: "User".into(),
                    doc_map: Some(json!({"name":"alice"})),
                    ..Default::default()
                }
                .into(),
                count(1),
                PatchCollection {
                    patch: r#"[{"op":"add","path":"/User/DocIDBitmap","value":true}]"#.into(),
                    ..Default::default()
                }
                .into(),
                count(1),
                Restart::default().into(),
                count(1),
            ],
            ..Default::default()
        }
        .execute();
    }
}
