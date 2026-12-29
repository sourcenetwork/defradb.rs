use integration_test::actions::{AddCollection, AddDoc, DeleteDoc, Request, TxnBegin, TxnDiscard};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn check_visibility(id: &'static str, request: Request) {
    TestCase {
        id,
        actions: vec![
            AddCollection {
                sdl: "type Users { Name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"Name": "John"})),
                common: Common {
                    capture: captures([("live", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"Name": "Andy"})),
                common: Common {
                    capture: captures([("deleted", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            DeleteDoc {
                collection: "Users".into(),
                doc_id: Text::reference("deleted"),
                ..Default::default()
            }
            .into(),
            request.clone().into(),
            TxnBegin::default().into(),
            Request {
                txn: Some(0),
                ..request
            }
            .into(),
            TxnDiscard::default().into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.doc_id.visibility")]
fn empty_ids_select_nothing() {
    check_visibility(
        integration_test::scenario_id!(),
        Request {
            request: r#"query($ids: [ID!]!) {
                literal: Users(docID: [], showDeleted: true) { Name _deleted }
                variable: Users(docID: $ids, showDeleted: true) { Name _deleted }
                liveLiteral: Users(docID: [], showDeleted: false) { Name _deleted }
                liveVariable: Users(docID: $ids, showDeleted: false) { Name _deleted }
            }"#
            .into(),
            variables: Some(json!({"ids": []})),
            expected_data: json!({"literal": [], "variable": [], "liveLiteral": [], "liveVariable": []}),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.doc_id.visibility")]
fn singletons_respect_deletion() {
    check_visibility(
        integration_test::scenario_id!(),
        Request {
            request: r#"query($live: [ID!]!, $deleted: [ID!]!) {
                live: Users(docID: $live, showDeleted: true) { Name _deleted }
                deleted: Users(docID: $deleted, showDeleted: true) { Name _deleted }
                visible: Users(docID: $live, showDeleted: false) { Name _deleted }
                hidden: Users(docID: $deleted, showDeleted: false) { Name _deleted }
            }"#
            .into(),
            variables: Some(json!({"live": [m::r("live")], "deleted": [m::r("deleted")]})),
            expected_data: json!({
                "live": [{"Name": "John", "_deleted": false}],
                "deleted": [{"Name": "Andy", "_deleted": true}],
                "visible": [{"Name": "John", "_deleted": false}],
                "hidden": [],
            }),
            ..Default::default()
        },
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.doc_id.visibility")]
fn omitted_and_null_ids_leave_visibility_unrestricted() {
    let live = json!({"Name": "John", "_deleted": false});
    let deleted = json!({"Name": "Andy", "_deleted": true});
    check_visibility(
        integration_test::scenario_id!(),
        Request {
            request: r#"{
                omitted: Users(showDeleted: true) { Name _deleted }
                explicitNull: Users(docID: null, showDeleted: true) { Name _deleted }
                liveOmitted: Users(showDeleted: false) { Name _deleted }
                liveNull: Users(docID: null, showDeleted: false) { Name _deleted }
            }"#
            .into(),
            expected_data: json!({
                "omitted": [live, deleted], "explicitNull": [live, deleted],
                "liveOmitted": [live], "liveNull": [live],
            }),
            common: Common {
                unordered_documents: vec!["/data/omitted".into(), "/data/explicitNull".into()],
                ..Default::default()
            },
            ..Default::default()
        },
    );
}
