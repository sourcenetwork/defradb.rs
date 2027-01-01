//! A Blob follows one set of rules wherever a request selects it: in related
//! documents, their groups, a mutation's answer and an older commit. Go's Blob has
//! no members.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::{
    Actions, AddDoc, AddView, RefreshViews, Request, TxnBegin, TxnCommit,
};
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
        refused(
            "query { Rec(groupBy: [owner]) { owner { pic { bytes } } } }",
            &format!("{OVER_CAP}Own.pic"),
        ),
        refused(
            "query { Rec(groupBy: [title]) { title GROUP(groupBy: [owner]) { owner { pic { bytes } } } } }",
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
fn an_explained_mutation_refuses_a_wrong_blob_selection() {
    let mut actions = records(b"hello", b"ann");
    for kind in ["simple", "debug", "predict"] {
        for selection in ["audio", "owner { pic }"] {
            actions.push(refused(
                format!(
                    "mutation @explain(type: {kind}) {{ add_Rec(input: {{title: \"y\"}}) \
                     {{ {selection} }} }}"
                ),
                NO_MEMBERS,
            ));
            actions.push(refused(
                format!(
                    "mutation @explain(type: {kind}) \
                     {{ update_Rec(filter: {{title: {{_eq: \"x\"}}}}, input: {{n: 9}}) \
                     {{ {selection} }} }}"
                ),
                NO_MEMBERS,
            ));
        }
    }
    actions.push(nothing_was_written());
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

/// `x` is as [`records`] stored it, and no other `Rec` is there.
fn nothing_was_written() -> Actions {
    answers(
        "query { Rec { title n owner { name } } }",
        json!({ "Rec": [{ "title": "x", "n": 1, "owner": { "name": "ann" } }] }),
    )
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn an_exporting_mutation_with_a_wrong_blob_selection_writes_nothing() {
    let mut actions = records(b"hello", b"ann");
    actions.extend([
        refused(
            "mutation { \
             a: update_Rec(filter: {title: {_eq: \"x\"}}, input: {n: 9}) \
             { title @export(as: \"t\") audio } \
             b: update_Own(filter: {name: {_ne: $t}}, input: {name: \"bob\"}) { name } }",
            NO_MEMBERS,
        ),
        nothing_was_written(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn an_explained_mutation_in_a_transaction_with_a_wrong_blob_selection_writes_nothing() {
    let mut actions = records(b"hello", b"ann");
    actions.extend([
        TxnBegin::default().into(),
        Request {
            txn: Some(0),
            request:
                "mutation @explain(type: execute) { add_Rec(input: {title: \"y\"}) { audio } }"
                    .into(),
            expected_error: Some(NO_MEMBERS.into()),
            ..Default::default()
        }
        .into(),
        TxnCommit::default().into(),
        nothing_was_written(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_related_document_with_the_field_names_of_a_blob_is_checked() {
    let update = |n: u32, selection: &str| {
        format!(
            "mutation {{ update_Rec(filter: {{title: {{_eq: \"x\"}}}}, input: {{n: {n}}}) \
             {{ {selection} }} }}"
        )
    };
    run(vec![
        add("type Rec { title: String n: Int part: Part } \
             type Part { bytes: Blob size: Int recs: [Rec] }"
            .into()),
        stores("Part", json!({ "bytes": "aGVsbG8=", "size": 7 }), "part"),
        stores(
            "Rec",
            json!({ "title": "x", "n": 1, "part": m::r("part") }),
            "rec",
        ),
        Request {
            request: "query { Rec { _version { cid } } }".into(),
            common: Common {
                capture: captures([("cid", "/data/Rec/0/_version/0/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        refused(update(9, "part { bytes }"), NO_MEMBERS),
        refused(
            Text::concat([
                Text::from("query { Rec(cid: \""),
                Text::reference("cid"),
                Text::from("\") { part { bytes } } }"),
            ]),
            NO_MEMBERS,
        ),
        answers("query { Rec { n } }", json!({ "Rec": [{ "n": 1 }] })),
        answers(
            &update(2, "part { size }"),
            json!({ "update_Rec": [{ "part": { "size": 7 } }] }),
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn two_selections_of_one_blob_are_merged() {
    let pic = json!({ "size": 3, "bytes": "YW5u" });
    let mut actions = records(b"hello", b"ann");
    actions.extend([
        answers(
            "query { Rec { audio { size } ...F owner { pic { size } pic { bytes } } } } \
             fragment F on Rec { audio { bytes local } }",
            json!({ "Rec": [{
                "audio": { "size": 5, "bytes": "aGVsbG8=", "local": true },
                "owner": { "pic": pic },
            }] }),
        ),
        answers(
            "mutation { update_Rec(filter: {title: {_eq: \"x\"}}, input: {n: 2}) \
             { audio { size } audio { bytes } owner { pic { bytes } pic { size } } } }",
            json!({ "update_Rec": [{
                "audio": { "size": 5, "bytes": "aGVsbG8=" },
                "owner": { "pic": pic },
            }] }),
        ),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn bytes_selected_twice_with_different_arguments_are_refused() {
    let audio = "bytes of one Blob are selected twice with different arguments. Field: audio";
    let pic = "bytes of one Blob are selected twice with different arguments. Field: pic";
    let mut actions = records(b"hello", b"ann");
    actions.extend([
        refused(
            "query { Rec { audio { bytes } audio { bytes(offset: 0, length: 2) } } }",
            audio,
        ),
        refused(
            "query { Rec { audio { bytes(offset: 0, length: 2) } audio { bytes } } }",
            audio,
        ),
        refused(
            "query { Rec { audio { bytes bytes(offset: 0, length: 2) } } }",
            audio,
        ),
        refused(
            "query { Rec { audio { bytes } ...F } } \
             fragment F on Rec { audio { bytes(offset: 0, length: 2) } }",
            audio,
        ),
        refused(
            "query { Rec { owner { pic { bytes } pic { bytes(offset: 0, length: 2) } } } }",
            pic,
        ),
        refused(
            "mutation { update_Rec(filter: {title: {_eq: \"x\"}}, input: {n: 2}) \
             { audio { bytes } audio { bytes(offset: 0, length: 2) } } }",
            audio,
        ),
        answers(
            "query { Rec { audio { bytes(offset: 0, length: 2) } \
             audio { bytes(offset: 0, length: 2) } } }",
            json!({ "Rec": [{ "audio": { "bytes": "aGU=" } }] }),
        ),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_wrong_blob_selection_beside_the_versions_is_refused() {
    let mut actions = records(b"hello", b"ann");
    actions.extend([
        refused("query { Rec { audio _version { cid } } }", NO_MEMBERS),
        refused(
            "query { Rec { owner { pic } _version { cid } } }",
            NO_MEMBERS,
        ),
    ]);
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
    let view = |query: &str, name: &str, mode: &str, expected_error: Option<String>| {
        AddView {
            query: query.into(),
            sdl: format!(
                "type {name} @storage(mode: {mode}) {{ name: String b: {name}R }}\n\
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
        view(source, "Live", "OnDemand", None),
        view(source, "Kept", "Dagless", None),
        view(source, "Stored", "Materialized", None),
        RefreshViews::default().into(),
        read("Live"),
        read("Kept"),
        read("Stored"),
        view(
            "L { name b { name pic } }",
            "Bare",
            "OnDemand",
            Some(NO_MEMBERS.into()),
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.view")]
fn a_view_renames_the_blob_of_a_related_document() {
    let view = |name: &str, mode: &str| {
        AddView {
            query: "Rec { n owner { face: pic { hash size bytes } } }".into(),
            sdl: format!(
                "type {name} @storage(mode: {mode}) {{ n: Int owner: {name}Own }}\n\
                 interface {name}Own {{ face: Blob }}"
            )
            .into(),
            ..Default::default()
        }
        .into()
    };
    let read = |name: &str| {
        answers(
            &format!("query {{ {name} {{ n owner {{ face {{ size bytes }} }} }} }}"),
            json!({ name: [{ "n": 1, "owner": { "face": { "size": 3, "bytes": "YW5u" } } }] }),
        )
    };
    let mut actions = records(b"hello", b"ann");
    actions.extend([
        view("Live", "OnDemand"),
        view("Kept", "Dagless"),
        view("Stored", "Materialized"),
        RefreshViews::default().into(),
        read("Live"),
        read("Kept"),
        read("Stored"),
        refused(
            "query { Live { owner { fce { size } } } }",
            "Cannot query field \"fce\" on type \"LiveOwn\"",
        ),
    ]);
    run(actions);
}

/// What is asked of the view of that name.
type ViewRequests = fn(&str) -> Vec<Actions>;

/// Runs `requests` over a view of each storage mode, whose related documents are a
/// collection's own and come from `source`.
fn run_over_own(source: &str, requests: ViewRequests) {
    let views = [
        ("Live", "OnDemand"),
        ("Kept", "Dagless"),
        ("Stored", "Materialized"),
    ];
    let mut actions = records(b"hello", b"ann");
    actions.extend(views.map(|(name, mode)| {
        AddView {
            query: format!("Rec {{ n owner {{ {source} }} }}").into(),
            sdl: format!("type {name} @storage(mode: {mode}) {{ n: Int owner: Own }}").into(),
            ..Default::default()
        }
        .into()
    }));
    actions.push(RefreshViews::default().into());
    actions.extend(views.into_iter().flat_map(|(name, _)| requests(name)));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.view")]
fn a_view_renames_the_blob_of_a_collections_own_document() {
    run_over_own("face: pic { hash size bytes }", |name| {
        vec![
            answers(
                &format!(
                    "query {{ {name} {{ owner {{ f: face {{ size bytes(offset: 1, length: 1) }} }} }} }}"
                ),
                json!({ name: [{ "owner": { "f": { "size": 3, "bytes": "bg==" } } }] }),
            ),
            refused(format!("query {{ {name} {{ owner {{ face }} }} }}"), NO_MEMBERS),
        ]
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.view")]
fn a_view_gives_a_plain_value_the_name_of_a_blob() {
    run_over_own("pic: name", |name| {
        vec![answers(
            &format!("query {{ {name} {{ owner {{ pic }} }} }}"),
            json!({ name: [{ "owner": { "pic": "ann" } }] }),
        )]
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.view")]
fn a_related_document_of_a_view_selected_twice_answers_all_members_of_its_blob() {
    run_over_own("pic { hash size bytes }", |name| {
        vec![
            answers(
                &format!(
                    "query {{ {name} {{ owner {{ pic {{ size }} }} owner {{ pic {{ bytes }} }} }} }}"
                ),
                json!({ name: [{ "owner": { "pic": { "size": 3, "bytes": "YW5u" } } }] }),
            ),
            refused(
                format!(
                    "query {{ {name} {{ owner {{ pic {{ bytes }} }} \
                     owner {{ pic {{ bytes(offset: 1) }} }} }} }}"
                ),
                "bytes of one Blob are selected twice with different arguments. Field: pic",
            ),
        ]
    });
}
