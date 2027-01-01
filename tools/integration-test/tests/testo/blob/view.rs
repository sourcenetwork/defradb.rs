//! A view names the members of a Blob it selects (`defra.blob.view`). Go's Blob
//! has none.

use integration_test::actions::{Actions, AddDoc, AddView, PatchCollection, RefreshViews, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::support::add;

const PERSON: &str = "type Person { name: String photo: Blob \
    boss: Person @primary @relation(name: \"boss\") team: [Person] @relation(name: \"boss\") }";

fn run(actions: Vec<Actions>) {
    TestCase {
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn view(query: &str, sdl: String) -> Actions {
    AddView {
        query: query.into(),
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.blob.view")]
fn a_view_reads_a_blob_through_a_relation_to_its_own_type() {
    let source = "Person { name boss { name photo { hash size bytes } } }";
    let sdl = |name: &str, mode: &str| {
        format!(
            "type {name} @storage(mode: {mode}) {{ name: String boss: {name}Boss }}\n\
             interface {name}Boss {{ name: String photo: Blob }}"
        )
    };
    let read = |name: &str| {
        Request {
            request: format!(
                "query {{ {name}(filter: {{name: {{_eq: \"bob\"}}}}) {{ boss {{ name photo {{ size bytes }} }} }} }}"
            )
            .into(),
            expected_data: json!({
                name: [{ "boss": { "name": "ann", "photo": { "size": 5, "bytes": "aGVsbG8=" } } }]
            }),
            ..Default::default()
        }
        .into()
    };
    run(vec![
        add(PERSON.into()),
        AddDoc {
            collection: "Person".into(),
            doc_map: Some(json!({ "name": "ann", "photo": "aGVsbG8=" })),
            common: Common {
                capture: captures([("ann", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Person".into(),
            doc_map: Some(json!({ "name": "bob", "boss": m::r("ann") })),
            ..Default::default()
        }
        .into(),
        view(source, sdl("Live", "OnDemand")),
        view(source, sdl("Kept", "Dagless")),
        view(source, sdl("Stored", "Materialized")),
        RefreshViews::default().into(),
        read("Live"),
        read("Kept"),
        read("Stored"),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.view")]
fn a_patched_view_names_the_members_too() {
    let patch = |fields: &str, expected_error: Option<String>| {
        PatchCollection {
            patch: format!(
                r#"[{{"op": "replace", "path": "/People/Query/Query/Fields", "value": [{fields}]}}]"#
            )
            .into(),
            expected_error,
            ..Default::default()
        }
        .into()
    };
    run(vec![
        add(PERSON.into()),
        view(
            "Person { name }",
            "type People @storage(mode: OnDemand) { name: String photo: Blob }".into(),
        ),
        patch(
            r#"{"Name": "name"}, {"Name": "photo"}"#,
            Some("Field \"photo\" of type \"Blob\" must have a selection of subfields".into()),
        ),
        patch(
            r#"{"Name": "name"}, {"Name": "photo", "Fields": [{"Name": "size"}]}"#,
            None,
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_member_renamed_through_a_views_related_document_answers_under_its_name() {
    run(vec![
        add(PERSON.into()),
        AddDoc {
            collection: "Person".into(),
            doc_map: Some(json!({ "name": "ann", "photo": "aGVsbG8=" })),
            common: Common {
                capture: captures([("ann", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Person".into(),
            doc_map: Some(json!({ "name": "bob", "boss": m::r("ann") })),
            ..Default::default()
        }
        .into(),
        view(
            "Person { name boss { name photo { hash size bytes } } }",
            "type People @storage(mode: OnDemand) { name: String boss: PeopleBoss }\n\
             interface PeopleBoss { name: String photo: Blob }"
                .into(),
        ),
        Request {
            request: "query { People(filter: {name: {_eq: \"bob\"}}) { boss { photo { s: size b: bytes } } } }"
                .into(),
            expected_data: json!({
                "People": [{ "boss": { "photo": { "s": 5, "b": "aGVsbG8=" } } }]
            }),
            ..Default::default()
        }
        .into(),
    ]);
}
