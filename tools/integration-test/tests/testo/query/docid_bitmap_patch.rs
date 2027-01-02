use integration_test::actions::{
    Actions, AddCollection, AddDoc, GetCollections, PatchCollection, Request,
};
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

use super::docid_bitmap_lifecycle::whole_version_after;

fn patch(value: &str) -> ActionInstance<Actions> {
    PatchCollection {
        patch: value.into(),
        ..Default::default()
    }
    .into()
}

fn add(name: &str) -> ActionInstance<Actions> {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({"name":name})),
        ..Default::default()
    }
    .into()
}

fn count(value: u64) -> ActionInstance<Actions> {
    Request {
        request: "query { COUNT(User: {}) }".into(),
        expected_data: json!({"COUNT":value}),
        ..Default::default()
    }
    .into()
}

fn enabled() -> ActionInstance<Actions> {
    patch(r#"[{"op":"test","path":"/User/DocIDBitmap","value":true}]"#)
}

fn execute(actions: Vec<ActionInstance<Actions>>) {
    let mut setup = vec![
        AddCollection {
            sdl: "type User @docIDBitmap { name: String }".into(),
            ..Default::default()
        }
        .into(),
        add("alice"),
    ];
    setup.extend(actions);
    let case = TestCase {
        actions: setup,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    };
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.patch")]
fn moving_the_flag_to_another_member_invalidates_the_bitmap() {
    execute(vec![
        count(1),
        patch(r#"[{"op":"move","from":"/User/DocIDBitmap","path":"/User/IsActive"}]"#),
        add("bob"),
        patch(r#"[{"op":"add","path":"/User/DocIDBitmap","value":true}]"#),
        enabled(),
        count(2),
        add("carol"),
        count(3),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.patch")]
fn ordered_flag_writes_and_whole_version_restoration_keep_the_final_value() {
    execute(vec![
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
        patch(
            r#"[{"op":"add","path":"/User/DocIDBitmap","value":false},{"op":"add","path":"/User/DocIDBitmap","value":true}]"#,
        ),
        enabled(),
        PatchCollection {
            patch: whole_version_after(
                true,
                r#"{"op":"add","path":"/User/DocIDBitmap","value":false},"#,
            ),
            ..Default::default()
        }
        .into(),
        enabled(),
        count(1),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.patch")]
fn copy_and_move_ignore_unused_value_members() {
    execute(vec![
        patch(
            r#"[{"op":"copy","from":"/User/IsActive","path":"/User/DocIDBitmap","value":false}]"#,
        ),
        enabled(),
        patch(
            r#"[{"op":"copy","from":"/User/IsActive","path":"/User/DocIDBitmap","value":"ignored"}]"#,
        ),
        enabled(),
        patch(
            r#"[{"op":"move","from":"/User/IsActive","path":"/User/DocIDBitmap","value":false}]"#,
        ),
        enabled(),
        patch(
            r#"[{"op":"move","from":"/User/IsActive","path":"/User/DocIDBitmap","value":"ignored"}]"#,
        ),
        enabled(),
        count(1),
    ]);
}
