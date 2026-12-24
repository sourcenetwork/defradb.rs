//! A view over a collection under a document policy shows each caller the
//! documents a direct query shows them, whoever defined the view; a view
//! that stores its rows cannot read such a collection.

use integration_test::actions::{
    AddCollection, AddDACActorRelationship, AddDoc, AddView, NewNode, PatchCollection, Request,
};
use integration_test::scenario::identity::NODE_IDENTITY_BASE;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::documents::common::{add, notes, Action, CLIENTS, POLICY};
use super::relationship_collection::common::sdl;

const NODE_SEED: u64 = 42;

/// The node's own identity, as a caller.
const NODE: u64 = NODE_IDENTITY_BASE + NODE_SEED;

const OWNER: u64 = 1;
const STRANGER: u64 = 2;
const READER: u64 = 3;

const STORED: &str = "a view that stores its rows cannot read a collection with a document policy, since each caller reads other documents of it; a view with @materialized(if: false) reads them for each caller.";

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

fn as_seed(seed: Option<u64>) -> Common {
    Common {
        identity_seed: seed,
        ..Default::default()
    }
}

/// A note with `text` added by `seed`, or with no identity (the node's).
fn note(seed: Option<u64>, text: &str, name: &str) -> Action {
    AddDoc {
        collection: "Notes".into(),
        doc_map: Some(json!({ "text": text })),
        common: Common {
            capture: captures([(name, "/docID")]),
            ..as_seed(seed)
        },
        ..Default::default()
    }
    .into()
}

/// The owner's note, the stranger's, and the node's, with a writer on the
/// owner's: the reader.
fn start() -> Vec<Action> {
    let mut actions: Vec<Action> = vec![NewNode {
        node_identity_seed: Some(NODE_SEED),
        ..Default::default()
    }
    .into()];
    actions.extend(add(POLICY, "p", OWNER));
    actions.extend([
        notes("p", OWNER),
        note(Some(OWNER), "the owner's", "o"),
        note(Some(STRANGER), "the stranger's", "s"),
        note(None, "the node's", "n"),
        AddDACActorRelationship {
            target_identity_seed: Some(READER),
            collection: "Notes".into(),
            doc_id: Text::reference("o"),
            relation: "writer".into(),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed(Some(OWNER)),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

/// `seed` (anonymous for `None`) reads `query`, expecting `expected`.
fn reads(seed: Option<u64>, query: &str, expected: Value) -> Action {
    Request {
        request: query.into(),
        expected_data: expected,
        common: as_seed(seed),
        ..Default::default()
    }
    .into()
}

/// The texts a caller reads through `NoteView`, in order.
fn view_reads(seed: Option<u64>, texts: &[&str]) -> Action {
    let rows: Vec<Value> = texts.iter().map(|text| json!({ "text": text })).collect();
    reads(
        seed,
        "query { NoteView(order: {text: ASC}) { text } }",
        json!({ "NoteView": rows }),
    )
}

/// The stranger defines `NoteView` over `Notes`, read at read time.
fn live_view() -> Action {
    AddView {
        query: "Notes { text }".into(),
        sdl: "type NoteView @materialized(if: false) { text: String }".into(),
        common: as_seed(Some(STRANGER)),
        ..Default::default()
    }
    .into()
}

/// Every caller reads through the stranger's view what a direct query of
/// the notes gives them, and nothing more.
#[test]
#[mantra_macros::req_test("defra.acp.documents.views")]
fn a_view_shows_each_caller_the_notes_it_may_read() {
    let mut actions = start();
    actions.extend([
        live_view(),
        view_reads(Some(OWNER), &["the owner's"]),
        view_reads(Some(READER), &["the owner's"]),
        view_reads(Some(STRANGER), &["the stranger's"]),
        view_reads(None, &[]),
        view_reads(Some(NODE), &["the node's"]),
        reads(
            Some(STRANGER),
            r#"query { NoteView(filter: {text: {_eq: "the owner's"}}) { text } }"#,
            json!({ "NoteView": [] }),
        ),
    ]);
    run(actions);
}

/// A view a caller defines over the stranger's view reads through it, so
/// each caller still reads only its own notes.
#[test]
#[mantra_macros::req_test("defra.acp.documents.views")]
fn a_view_over_a_view_shows_each_caller_the_notes_it_may_read() {
    let mut actions = start();
    actions.extend([
        live_view(),
        AddView {
            query: "NoteView { text }".into(),
            sdl: "type OuterView @materialized(if: false) { text: String }".into(),
            common: as_seed(Some(OWNER)),
            ..Default::default()
        }
        .into(),
        reads(
            Some(STRANGER),
            "query { OuterView { text } }",
            json!({ "OuterView": [{ "text": "the stranger's" }] }),
        ),
        reads(
            None,
            "query { OuterView { text } }",
            json!({ "OuterView": [] }),
        ),
    ]);
    run(actions);
}

/// A view that stores its rows, as a view does unless it says otherwise, is
/// refused over the notes, by anyone, the owner included, and so is one over
/// a view of the notes; no view is left behind.
#[test]
#[mantra_macros::req_test("defra.acp.documents.views")]
fn a_view_that_stores_its_rows_cannot_read_the_notes() {
    let mut actions = start();
    for seed in [STRANGER, OWNER] {
        actions.push(
            AddView {
                query: "Notes { text }".into(),
                sdl: "type StoredView { text: String }".into(),
                expected_error: Some(format!("{STORED} View: StoredView, Collection: Notes")),
                common: as_seed(Some(seed)),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        AddView {
            query: "Notes { text }".into(),
            sdl: "type ExplicitView @materialized(if: true) { text: String }".into(),
            expected_error: Some(format!("{STORED} View: ExplicitView, Collection: Notes")),
            common: as_seed(Some(STRANGER)),
            ..Default::default()
        }
        .into(),
        live_view(),
        AddView {
            query: "NoteView { text }".into(),
            sdl: "type StoredOuterView { text: String }".into(),
            expected_error: Some(format!("{STORED} View: StoredOuterView, Collection: Notes")),
            common: as_seed(Some(STRANGER)),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{"op": "replace", "path": "/NoteView/IsMaterialized", "value": true}]"#
                .into(),
            expected_error: Some(format!("{STORED} View: NoteView, Collection: Notes")),
            ..Default::default()
        }
        .into(),
        reads(
            Some(STRANGER),
            r#"query { __type(name: "StoredView") { name } }"#,
            json!({ "__type": null }),
        ),
        view_reads(Some(STRANGER), &["the stranger's"]),
    ]);
    run(actions);
}

/// A view of a collection without a policy that selects a related
/// collection under one shows each caller only the related notes it may
/// read; stored, it is refused.
#[test]
#[mantra_macros::req_test("defra.acp.documents.views")]
fn a_view_of_a_related_collection_shows_each_caller_the_notes_it_may_read() {
    let mut actions: Vec<Action> = vec![NewNode {
        node_identity_seed: Some(NODE_SEED),
        ..Default::default()
    }
    .into()];
    actions.extend(add(POLICY, "p", OWNER));
    actions.extend([
        AddCollection {
            sdl: Text::concat([
                Text::from("type Shelf { name: String notes: [Notes] }\ntype Notes @policy(id: \""),
                Text::reference("p"),
                Text::from("\", resource: \"note\") { text: String shelf: Shelf }"),
            ]),
            common: as_seed(Some(OWNER)),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Shelf".into(),
            doc_map: Some(json!({ "name": "top" })),
            common: Common {
                capture: captures([("shelf", "/docID")]),
                ..as_seed(Some(OWNER))
            },
            ..Default::default()
        }
        .into(),
    ]);
    for (seed, text) in [(OWNER, "the owner's"), (STRANGER, "the stranger's")] {
        actions.push(
            Request {
                request: sdl(
                    &format!(
                        r#"mutation {{ add_Notes(input: {{text: "{text}", shelf: "{{shelf}}"}}) {{ text }} }}"#
                    ),
                    &["shelf"],
                ),
                expected_data: json!({ "add_Notes": [{ "text": text }] }),
                common: as_seed(Some(seed)),
                ..Default::default()
            }
            .into(),
        );
    }
    let shelf_reads = |seed: Option<u64>, texts: &[&str]| {
        let notes: Vec<Value> = texts.iter().map(|text| json!({ "text": text })).collect();
        reads(
            seed,
            "query { ShelfView { name notes { text } } }",
            json!({ "ShelfView": [{ "name": "top", "notes": notes }] }),
        )
    };
    actions.extend([
        AddView {
            query: "Shelf { name notes { text } }".into(),
            sdl: "type ShelfView @materialized(if: false) { name: String notes: [NoteRow] }\ninterface NoteRow { text: String }".into(),
            common: as_seed(Some(STRANGER)),
            ..Default::default()
        }
        .into(),
        shelf_reads(Some(OWNER), &["the owner's"]),
        shelf_reads(Some(STRANGER), &["the stranger's"]),
        shelf_reads(None, &[]),
        AddView {
            query: "Shelf { name notes { text } }".into(),
            sdl: "type StoredShelfView { name: String notes: [StoredNoteRow] }\ninterface StoredNoteRow { text: String }".into(),
            expected_error: Some(format!("{STORED} View: StoredShelfView, Collection: Notes")),
            common: as_seed(Some(STRANGER)),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// A downsampled collection stores the rows it computes, so it is refused
/// over a collection under a policy as a materialized view is.
#[test]
#[mantra_macros::req_test("defra.acp.documents.views")]
fn a_downsample_cannot_read_a_collection_under_a_policy() {
    let mut actions: Vec<Action> = vec![NewNode {
        node_identity_seed: Some(NODE_SEED),
        ..Default::default()
    }
    .into()];
    actions.extend(add(POLICY, "p", OWNER));
    actions.extend([
        AddCollection {
            sdl: sdl(
                r#"type Metrics @policy(id: "{p}", resource: "note") { label: String ts: DateTime value: Int }"#,
                &["p"],
            ),
            common: as_seed(Some(OWNER)),
            ..Default::default()
        }
        .into(),
        AddView {
            query: "Metrics { label ts value }".into(),
            sdl: r#"type MetricRollup @downsample(interval: "1000ms", timeField: "ts") {
                label: String
                source_doc_id: String
                source_height: Int
                window_start: DateTime
                window_end: DateTime
                count: Int
                sum: Int
                avg: Float
                min: Int
                max: Int
            }"#
            .into(),
            expected_error: Some(format!(
                "{STORED} View: MetricRollup, Collection: Metrics"
            )),
            common: as_seed(Some(STRANGER)),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}
