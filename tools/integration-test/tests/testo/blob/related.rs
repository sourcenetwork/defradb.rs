//! A Blob follows one set of rules wherever a request selects it: in related
//! documents, their groups, a mutation's answer and an older commit. Go's Blob has
//! no members.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::{Actions, AddDoc, AddView, RefreshViews, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::support::add;

/// The node's default cap on the value bytes one `bytes` answer carries.
const CAP: usize = 1_048_576;
const NO_MEMBERS: &str = "of type \"Blob\" must have a selection of subfields";
const OVER_CAP: &str = "bytes response size exceeds the cap. Field: ";

fn run(actions: Vec<Actions>) {
    TestCase {
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn stores(collection: &str, doc: Value, name: &str) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
        common: Common {
            capture: captures([(name, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn answers(request: &str, expected_data: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data,
        ..Default::default()
    }
    .into()
}

fn refused(request: impl Into<Text>, error: &str) -> Actions {
    Request {
        request: request.into(),
        expected_error: Some(error.into()),
        ..Default::default()
    }
    .into()
}

/// One `Rec` holding `audio`, owned by an `Own` holding `pic`.
fn records(audio: &[u8], pic: &[u8]) -> Vec<Actions> {
    vec![
        add("type Rec { title: String n: Int audio: Blob owner: Own } \
             type Own { name: String pic: Blob recs: [Rec] }"
            .into()),
        stores(
            "Own",
            json!({ "name": "ann", "pic": STANDARD.encode(pic) }),
            "own",
        ),
        stores(
            "Rec",
            json!({
                "title": "x",
                "n": 1,
                "audio": STANDARD.encode(audio),
                "owner": m::r("own"),
            }),
            "rec",
        ),
    ]
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_grouped_related_document_with_the_fields_of_a_blob_is_answered() {
    run(vec![
        add(
            "type Box { size: Int hash: String items: [It] } type It { kind: String box: Box }"
                .into(),
        ),
        stores("Box", json!({ "size": 7, "hash": "h" }), "box"),
        stores("It", json!({ "kind": "a", "box": m::r("box") }), "it"),
        answers(
            "query { It(groupBy: [kind]) { kind GROUP { box { size } } } }",
            json!({ "It": [{ "kind": "a", "GROUP": [{ "box": { "size": 7 } }] }] }),
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_blob_in_grouped_related_documents_answers_its_members() {
    let mut actions = records(b"hello", b"ann");
    actions.extend([
        answers(
            "query { Own { recs(groupBy: [title]) { title GROUP { n audio { size } } } } }",
            json!({ "Own": [{ "recs": [{
                "title": "x",
                "GROUP": [{ "n": 1, "audio": { "size": 5 } }],
            }] }] }),
        ),
        answers(
            "query { Own { recs(groupBy: [audio]) { audio { size } } } }",
            json!({ "Own": [{ "recs": [{ "audio": { "size": 5 } }] }] }),
        ),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.read.cap")]
fn a_blob_of_a_grouped_related_document_is_capped() {
    let over = vec![7; CAP + 1];
    let mut actions = records(&over, &over);
    actions.extend([
        refused(
            "query { Own { recs(groupBy: [audio]) { audio { bytes } } } }",
            &format!("{OVER_CAP}Rec.audio"),
        ),
        refused(
            "query { Own { recs(groupBy: [title]) { title GROUP { audio { bytes } } } } }",
            &format!("{OVER_CAP}Rec.audio"),
        ),
        refused(
            "query { Rec(groupBy: [title]) { GROUP { n owner { name pic { bytes } } } } }",
            &format!("{OVER_CAP}Own.pic"),
        ),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_mutation_answers_the_blob_of_a_related_document() {
    let mut actions = records(b"hello", b"ann");
    actions.push(answers(
        "mutation { update_Rec(filter: {title: {_eq: \"x\"}}, input: {n: 2}) \
         { title audio { size } owner { called: name pic { size bytes } } } }",
        json!({ "update_Rec": [{
            "title": "x",
            "audio": { "size": 5 },
            "owner": { "called": "ann", "pic": { "size": 3, "bytes": "YW5u" } },
        }] }),
    ));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_mutation_with_a_wrong_blob_selection_writes_nothing() {
    let mut actions = records(b"hello", b"ann");
    for (selection, error) in [
        ("audio", NO_MEMBERS),
        ("owner { pic }", NO_MEMBERS),
        ("audio { s: size }", "a member of a Blob cannot be renamed"),
        (
            "audio { nope }",
            "Cannot query field \"nope\" on type \"Blob\".",
        ),
    ] {
        actions.push(refused(
            format!("mutation {{ add_Rec(input: {{title: \"y\"}}) {{ {selection} }} }}"),
            error,
        ));
        actions.push(refused(
            format!(
                "mutation {{ update_Rec(filter: {{title: {{_eq: \"x\"}}}}, input: {{n: 9}}) \
                 {{ {selection} }} }}"
            ),
            error,
        ));
        actions.push(refused(
            format!(
                "mutation {{ delete_Rec(filter: {{title: {{_eq: \"x\"}}}}) {{ {selection} }} }}"
            ),
            error,
        ));
    }
    actions.push(answers(
        "query { Rec { title n } }",
        json!({ "Rec": [{ "title": "x", "n": 1 }] }),
    ));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.read.version")]
fn an_older_commit_refuses_a_wrong_blob_selection() {
    let mut actions = records(b"hello", b"ann");
    actions.push(
        Request {
            request: "query { Rec { _version { cid } } }".into(),
            common: Common {
                capture: captures([("cid", "/data/Rec/0/_version/0/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    for (selection, error) in [
        ("audio", NO_MEMBERS),
        ("owner { pic }", NO_MEMBERS),
        ("audio { s: size }", "a member of a Blob cannot be renamed"),
        (
            "audio { nope }",
            "Cannot query field \"nope\" on type \"Blob\".",
        ),
    ] {
        actions.push(refused(
            Text::concat([
                Text::from("query { Rec(cid: \""),
                Text::reference("cid"),
                Text::from(format!("\") {{ {selection} }} }}")),
            ]),
            error,
        ));
    }
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.view")]
fn a_view_reads_a_blob_between_two_types_that_each_hold_a_relation() {
    let view = |query: &str, name: &str, materialized: bool, expected_error: Option<String>| {
        AddView {
            query: query.into(),
            sdl: format!(
                "type {name} @materialized(if: {materialized}) {{ name: String b: {name}R }}\n\
                 interface {name}R {{ name: String pic: Blob }}"
            )
            .into(),
            expected_error,
            ..Default::default()
        }
        .into()
    };
    let read = |name: &str| {
        answers(
            &format!("query {{ {name} {{ name b {{ name pic {{ size bytes }} }} }} }}"),
            json!({ name: [{
                "name": "left",
                "b": { "name": "right", "pic": { "size": 5, "bytes": "aGVsbG8=" } },
            }] }),
        )
    };
    let source = "L { name b { name pic { hash size bytes } } }";
    run(vec![
        add(
            "type L { name: String b: R @primary @relation(name: \"one\") \
             c: R @relation(name: \"two\") } \
             type R { name: String pic: Blob a: L @relation(name: \"one\") \
             d: L @primary @relation(name: \"two\") }"
                .into(),
        ),
        stores("R", json!({ "name": "right", "pic": "aGVsbG8=" }), "right"),
        stores("L", json!({ "name": "left", "b": m::r("right") }), "left"),
        view(source, "Live", false, None),
        view(source, "Kept", true, None),
        RefreshViews::default().into(),
        read("Live"),
        read("Kept"),
        view(
            "L { name b { name pic } }",
            "Bare",
            false,
            Some(NO_MEMBERS.into()),
        ),
    ]);
}
