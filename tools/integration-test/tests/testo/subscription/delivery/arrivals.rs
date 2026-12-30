//! Local arrivals, visibility and retention (`defra.events.arrivals`).

use integration_test::actions::shared::Filter;
use integration_test::actions::{Actions, AddDoc, PurgeDocs, Request, Truncate};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use serde_json::json;

use super::visibility::{as_identity, case, collection, delete, OWNER, STRANGER};

/// `seed`, or nobody, adds a document named `name`, captured as `capture`.
fn add(name: &str, capture: &str, seed: u64) -> Actions {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "name": name })),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..as_identity(seed)
        },
        ..Default::default()
    }
    .into()
}

/// `_documentArrivals` of Users with `args`, as `seed` or as nobody.
fn arrivals<T>(args: T, seed: Option<u64>, expected: serde_json::Value) -> Actions
where
    T: Into<Text>,
{
    Request {
        request: Text::concat([
            Text::from(r#"query { _documentArrivals(collection: "Users", "#),
            args.into(),
            Text::from(") { head next entries { cursor docID } } }"),
        ]),
        expected_data: json!({ "_documentArrivals": expected }),
        common: Common {
            identity_seed: seed,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn page(head: &str, next: &str, entries: serde_json::Value) -> serde_json::Value {
    json!({ "head": head, "next": next, "entries": entries })
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.local")]
fn an_upsert_announces_the_created_document_only_once() {
    let upsert = r#"mutation {
        upsert_Users(filter: {name: {_eq: "Ann"}}, add: {name: "Ann"}, update: {name: "Anne"}) {
            _docID name
        }
    }"#;
    let mut actions = collection(false);
    actions.extend([
        Request {
            request: upsert.into(),
            expected_data: json!({"upsert_Users": [{"_docID": m::nonempty_string(), "name": "Ann"}]}),
            common: Common {
                capture: captures([("ann", "/data/upsert_Users/0/_docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: upsert.into(),
            expected_data: json!({"upsert_Users": [{"_docID": m::r("ann"), "name": "Anne"}]}),
            ..Default::default()
        }
        .into(),
        arrivals(
            r#"after: "0""#,
            None,
            page("1", "1", json!([{ "cursor": "1", "docID": m::r("ann") }])),
        ),
        arrivals(r#"after: "1""#, None, page("1", "1", json!([]))),
    ]);
    let mut case = case(actions);
    case.id = integration_test::scenario_id!();
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.visibility")]
fn hidden_arrivals_are_passed_and_not_shown() {
    let ann = || json!({ "cursor": "1", "docID": m::r("ann") });
    let bob = || json!({ "cursor": "2", "docID": m::r("bob") });
    let mut actions = collection(true);
    actions.push(add("Ann", "ann", OWNER));
    actions.push(add("Bob", "bob", STRANGER));
    actions.extend([
        arrivals(r#"after: "0""#, Some(OWNER), page("2", "2", json!([ann()]))),
        arrivals(
            r#"after: "0""#,
            Some(STRANGER),
            page("2", "2", json!([bob()])),
        ),
        arrivals(r#"after: "0""#, None, page("2", "2", json!([]))),
        arrivals(
            r#"after: "0", limit: 1"#,
            Some(STRANGER),
            page("2", "1", json!([])),
        ),
        arrivals(
            r#"after: "1", limit: 1"#,
            Some(STRANGER),
            page("2", "2", json!([bob()])),
        ),
        arrivals(
            r#"after: "1", limit: 1"#,
            Some(OWNER),
            page("2", "2", json!([])),
        ),
    ]);
    actions.push(delete("ann"));
    actions.extend([
        arrivals(
            r#"after: "0""#,
            Some(STRANGER),
            page("2", "2", json!([bob()])),
        ),
        arrivals(r#"after: "0""#, None, page("2", "2", json!([]))),
        arrivals(r#"after: "0""#, Some(OWNER), page("2", "2", json!([]))),
    ]);
    let mut case = case(actions);
    case.id = integration_test::scenario_id!();
    case.execute();
}

fn by_id() -> Text {
    Text::concat([
        Text::from(r#"after: "0", docID: [""#),
        Text::reference("bob"),
        Text::from(r#"", ""#),
        Text::reference("ann"),
        Text::from(r#""]"#),
    ])
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.retention")]
fn a_full_truncate_retires_arrivals_but_not_their_cursors() {
    let mut actions = collection(false);
    let recreated = || page("3", "3", json!([{ "cursor": "3", "docID": m::r("ann") }]));
    actions.extend([
        add("Ann", "ann", OWNER),
        add("Bob", "bob", OWNER),
        Truncate {
            collection: "Users".into(),
            ..Default::default()
        }
        .into(),
        arrivals(r#"after: "0", limit: 1"#, None, page("2", "2", json!([]))),
        arrivals(by_id(), None, page("2", "2", json!([]))),
        add("Ann", "ann_again", OWNER),
        arrivals(r#"after: "0", limit: 1"#, None, recreated()),
        arrivals(r#"after: "2""#, None, recreated()),
        arrivals(by_id(), None, recreated()),
        arrivals(r#"after: "3""#, None, page("3", "3", json!([]))),
    ]);
    let mut case = case(actions);
    case.id = integration_test::scenario_id!();
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.retention")]
fn a_delete_and_a_purge_keep_the_public_arrival() {
    let mut actions = collection(false);
    let original = || page("1", "1", json!([{ "cursor": "1", "docID": m::r("ann") }]));
    actions.extend([
        add("Ann", "ann", OWNER),
        delete("ann"),
        arrivals(r#"after: "0""#, None, original()),
        PurgeDocs {
            collection: "Users".into(),
            doc_ids: vec![Text::reference("ann")],
            expected_count: Some(1),
            ..Default::default()
        }
        .into(),
        arrivals(r#"after: "0""#, None, original()),
        Truncate {
            collection: "Users".into(),
            ..Default::default()
        }
        .into(),
        arrivals(r#"after: "0""#, None, page("1", "1", json!([]))),
    ]);
    let mut case = case(actions);
    case.id = integration_test::scenario_id!();
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.retention")]
fn a_filtered_truncate_keeps_arrivals() {
    let mut actions = collection(false);
    let both = || {
        page(
            "2",
            "2",
            json!([
                { "cursor": "1", "docID": m::r("ann") },
                { "cursor": "2", "docID": m::r("bob") },
            ]),
        )
    };
    actions.extend([
        add("Ann", "ann", OWNER),
        add("Bob", "bob", OWNER),
        Truncate {
            collection: "Users".into(),
            filter: Some(Filter {
                kind: "map".into(),
                value: Some(json!({ "_docID": { "_in": [m::r("ann")] } })),
            }),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "Bob" }] }),
            ..Default::default()
        }
        .into(),
        arrivals(r#"after: "0""#, None, both()),
        arrivals(by_id(), None, both()),
    ]);
    let mut case = case(actions);
    case.id = integration_test::scenario_id!();
    case.execute();
}
