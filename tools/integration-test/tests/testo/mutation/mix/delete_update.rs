//! Later mutation roots read the changes of earlier roots in the same request.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request, TxnBegin, TxnCommit};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn history(name: &str, deleted: bool, commits: &[&str]) -> Actions {
    let history: Vec<_> = commits
        .iter()
        .enumerate()
        .map(|(i, key)| json!({"height":i + 1, "cid":m::all(json!([m::cid(), m::same(key)]))}))
        .collect();
    Request {
        request: Text::concat([
            Text::from(r#"{ User(showDeleted: true) { _docID name _deleted } _commits(docID: [""#),
            Text::reference("ada"),
            Text::from(
                r#""], filter: {fieldName: {_eq: "_C"}}, order: {height: ASC}) { height cid } }"#,
            ),
        ]),
        expected_data: json!({
            "User":[{"_docID":m::r("ada"), "name":name, "_deleted":deleted}],
            "_commits":history
        }),
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, steps: impl IntoIterator<Item = Actions>) {
    let mut actions = vec![
        AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"name":"Ada"})),
            common: Common {
                capture: captures([("ada", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        history("Ada", false, &["create"]),
    ];
    actions.extend(steps);
    actions.push(live(None, json!([])));
    TestCase {
        id,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn live(txn: Option<usize>, rows: Value) -> Actions {
    Request {
        txn,
        request: "{ User { _docID name } }".into(),
        expected_data: json!({"User": rows}),
        ..Default::default()
    }
    .into()
}

const DELETE: &str = "gone: delete_User(docID: $ids) { _docID }";
const UPDATE: &str = r#"changed: update_User(docID: $ids, input: {name: "Bea"}) { _docID }"#;
const FILTER_UPDATE: &str =
    r#"update_User(filter: {name: {_eq: "Ada"}}, input: {name: "Bea"}) { _docID }"#;

fn mutation(roots: &str, expected_data: Value) -> Actions {
    Request {
        request: format!("mutation($ids: [ID!]!) {{ {roots} }}").into(),
        variables: Some(json!({"ids":[m::r("ada")]})),
        expected_data,
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.mutation.delete_update_order")]
fn a_delete_leaves_no_row_for_the_next_update() {
    run(
        integration_test::scenario_id!(),
        [
            mutation(
                &format!("{DELETE} {UPDATE}"),
                json!({"gone":[{"_docID":m::r("ada")}], "changed":[]}),
            ),
            history("Ada", true, &["create", "delete"]),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.mutation.delete_update_order")]
fn a_filter_skips_the_row_deleted_in_the_previous_root() {
    run(
        integration_test::scenario_id!(),
        [
            mutation(
                &format!("{DELETE} {FILTER_UPDATE}"),
                json!({"gone":[{"_docID":m::r("ada")}], "update_User":[]}),
            ),
            history("Ada", true, &["create", "delete"]),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.mutation.delete_update_order")]
fn an_update_before_the_delete_is_in_the_history() {
    let row = json!([{"_docID":m::r("ada")}]);
    run(
        integration_test::scenario_id!(),
        [
            mutation(
                &format!("{UPDATE} {DELETE}"),
                json!({"changed":row, "gone":row}),
            ),
            history("Bea", true, &["create", "update", "delete"]),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.mutation.delete_update_order")]
fn a_later_request_cannot_update_a_deleted_row() {
    run(
        integration_test::scenario_id!(),
        [
            mutation(DELETE, json!({"gone":[{"_docID":m::r("ada")}]})),
            history("Ada", true, &["create", "delete"]),
            mutation(UPDATE, json!({"changed":[]})),
            history("Ada", true, &["create", "delete"]),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.mutation.delete_update_order")]
fn a_filtered_update_skips_a_pending_delete() {
    run(
        integration_test::scenario_id!(),
        [
            TxnBegin {
                ..Default::default()
            }
            .into(),
            Request {
                txn: Some(0),
                request: format!("mutation($ids: [ID!]!) {{ {DELETE} }}").into(),
                variables: Some(json!({"ids":[m::r("ada")]})),
                expected_data: json!({"gone":[{"_docID":m::r("ada")}]}),
                ..Default::default()
            }
            .into(),
            Request {
                txn: Some(0),
                request: format!("mutation {{ {FILTER_UPDATE} }}").into(),
                expected_data: json!({"update_User":[]}),
                ..Default::default()
            }
            .into(),
            live(Some(0), json!([])),
            live(None, json!([{"_docID":m::r("ada"), "name":"Ada"}])),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            history("Ada", true, &["create", "delete"]),
        ],
    );
}
