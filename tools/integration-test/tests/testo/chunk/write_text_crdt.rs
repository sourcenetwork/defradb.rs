//! Text CRDT chunks keep the merged text's content and identity
//! (`defra.chunk.replicate.text_crdt`) and are refused when they need a
//! writer-owned vector or key (`defra.chunk.declare.text_shared`).

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddReplicator, DeleteDoc, NewNode, Request, TxnBegin,
    TxnCommit, UpdateDoc, WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use serde_json::json;

use super::support::{eventually, on, without_default_node};

const NODES: [&str; 2] = ["db0", "db1"];
const SCHEMA: &str = "type Note { body: String @chunk(maxChars: 64) @crdt(type: text) }";
const CHUNKS: &str = "Note__body_chunk";
const PRIORITY: &str = "alpha BRAVE BRAVE beta gamma";
const PRIORITY_MERGED: &str = "alpha BRAVE BRAVE beta gamma!";
const TIED_MERGED: &str = "alpha BRAVE beta gamma!";

fn update(node: &str, body: &str) -> Actions {
    UpdateDoc {
        collection: "Note".into(),
        doc_id: Text::reference("note"),
        doc_map: json!({ "body": body }),
        common: Common {
            retry: true,
            ..on(Some(node))
        },
        ..Default::default()
    }
    .into()
}

fn replicate(from: &str, to: &str) -> Actions {
    AddReplicator {
        target: to.into(),
        collections: vec!["Note".into()],
        common: on(Some(from)),
        ..Default::default()
    }
    .into()
}

fn read_chunk(node: &str, text: &str, version: &str) -> Actions {
    let identity = |field: &str| {
        m::all(json!([
            m::nonempty_string(),
            m::same(&format!("{version}.{field}")),
        ]))
    };
    let source = match version {
        "merged" => m::r("merged.source"),
        "followup" => m::all(json!([m::nonempty_string(), m::not(m::r("merged.source"))])),
        _ => unreachable!(),
    };
    eventually(
        Request {
            request: format!("query {{ Note {{ body }} {CHUNKS} {{ _docID text sourceCID }} }}")
                .into(),
            expected_data: json!({
                "Note": [{"body": text}],
                CHUNKS: [{"_docID": identity("chunk"), "text": text, "sourceCID": source}],
            }),
            common: on(Some(node)),
            ..Default::default()
        }
        .into(),
    )
}

fn capture_highest_priority_source(node: &str) -> Actions {
    eventually(
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("note"),
                Text::from(
                    r#"", filter: {height: {_eq: 3}, fieldName: {_eq: "body"}}, order: {cid: DESC}) { cid } }"#,
                ),
            ]),
            expected_data: json!({ "_commits": [{ "cid": m::cid() }] }),
            common: Common {
                capture: captures([("merged.source", "/data/_commits/0/cid")]),
                ..on(Some(node))
            },
            ..Default::default()
        }
        .into(),
    )
}

fn capture_tied_source(node: &str) -> Actions {
    eventually(
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("note"),
                Text::from(
                    r#"", filter: {height: {_eq: 2}, fieldName: {_eq: "body"}}, order: {cid: DESC}) { cid } }"#,
                ),
            ]),
            expected_data: json!({ "_commits": [{ "cid": m::cid() }, { "cid": m::cid() }] }),
            common: Common {
                capture: captures([("merged.source", "/data/_commits/0/cid")]),
                ..on(Some(node))
            },
            ..Default::default()
        }
        .into(),
    )
}

fn cluster_actions() -> Vec<Actions> {
    let mut actions = Vec::new();
    for node in NODES {
        actions.push(
            NewNode {
                network: true,
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: SCHEMA.into(),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in NODES {
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({ "body": "alpha beta gamma" })),
                common: match node {
                    "db0" => Common {
                        capture: captures([("note", "/docID")]),
                        ..on(Some(node))
                    },
                    _ => on(Some(node)),
                },
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.text_crdt")]
fn concurrent_text_edits_rebuild_the_merged_chunks() {
    let mut actions = cluster_actions();
    actions.extend([
        update("db0", "alpha BRAVE beta gamma"),
        update("db0", PRIORITY),
        update("db1", "alpha beta gamma!"),
        replicate("db0", "db1"),
        replicate("db1", "db0"),
        capture_highest_priority_source("db0"),
        read_chunk("db0", PRIORITY_MERGED, "merged"),
        read_chunk("db1", PRIORITY_MERGED, "merged"),
        NewNode {
            network: true,
            common: on(Some("db2")),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: SCHEMA.into(),
            common: on(Some("db2")),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(Some("db2")),
            ..Default::default()
        }
        .into(),
        replicate("db0", "db2"),
        read_chunk("db2", PRIORITY_MERGED, "merged"),
        update("db0", "alpha BRAVE beta gamma!!"),
        read_chunk("db1", "alpha BRAVE beta gamma!!", "followup"),
        read_chunk("db2", "alpha BRAVE beta gamma!!", "followup"),
        DeleteDoc {
            collection: "Note".into(),
            doc_id: Text::reference("note"),
            common: Common {
                retry: true,
                ..on(Some("db0"))
            },
            ..Default::default()
        }
        .into(),
    ]);
    for node in ["db0", "db1", "db2"] {
        actions.push(eventually(
            Request {
                request: format!("query {{ Note {{ _docID }} {CHUNKS} {{ _docID }} }}").into(),
                expected_data: json!({ "Note": [], CHUNKS: [] }),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        ));
    }
    without_default_node(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.text_crdt")]
fn equal_priority_text_edits_break_the_source_tie_by_cid() {
    let mut actions = cluster_actions();
    actions.extend([
        update("db0", "alpha BRAVE beta gamma"),
        update("db1", "alpha beta gamma!"),
        replicate("db0", "db1"),
        replicate("db1", "db0"),
        capture_tied_source("db0"),
        read_chunk("db0", TIED_MERGED, "merged"),
        read_chunk("db1", TIED_MERGED, "merged"),
    ]);
    without_default_node(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.declare.text_shared")]
fn text_chunk_fields_cannot_be_embedded_or_encrypted() {
    let mut actions: Vec<Actions> = vec![NewNode {
        common: on(Some("db0")),
        ..Default::default()
    }
    .into()];
    actions.push(
        AddCollection {
            sdl: r#"type Note {
                body: String @chunk(maxChars: 64) @crdt(type: text)
                body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", url: "http://e")
            }"#
            .into(),
            expected_error: Some(
                "@chunk on a Text CRDT field cannot have an @embedding. Field: Note.body".into(),
            ),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        AddCollection {
            sdl: SCHEMA.into(),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "body": "alpha beta gamma" })),
            common: Common {
                capture: captures([("note", "/docID")]),
                ..on(Some("db0"))
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "body": "refused encrypted note" })),
            is_doc_encrypted: Some(true),
            expected_error: Some(
                "@chunk on a Text CRDT field cannot be encrypted. Field: Note.body".into(),
            ),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        TxnBegin {
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "body": "alpha beta gamma" })),
            is_doc_encrypted: Some(true),
            expected_error: Some(
                "@chunk on a Text CRDT field cannot be encrypted. Field: Note.body".into(),
            ),
            txn: Some(0),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        TxnCommit {
            txn: 0,
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        TxnBegin {
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: Text::concat([
                r#"mutation { update_Note(docID: ""#.into(),
                Text::reference("note"),
                r#"", encrypt: true, input: {body: "alpha BRAVE beta gamma"}) { _docID } }"#.into(),
            ]),
            txn: Some(1),
            expected_error: Some(
                "@chunk on a Text CRDT field cannot be encrypted. Field: Note.body".into(),
            ),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        TxnCommit {
            txn: 1,
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: "query { Note { body } Note__body_chunk { text } }".into(),
            expected_data: json!({
                "Note": [{"body": "alpha beta gamma"}],
                CHUNKS: [{"text": "alpha beta gamma"}],
            }),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    );
    without_default_node(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.declare.text_shared")]
fn text_chunk_writes_refuse_inherited_document_encryption() {
    let rejected_update = |txn| {
        UpdateDoc {
            collection: "Note".into(),
            doc_id: Text::reference("note"),
            doc_map: json!({ "body": "alpha beta gamma" }),
            txn,
            expected_error: Some(
                "@chunk on a Text CRDT field cannot be encrypted. Field: Note.body".into(),
            ),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into()
    };

    without_default_node(vec![
        NewNode {
            kms: true,
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Note { title: String body: String @chunk(maxChars: 64) @crdt(type: text) }"
                .into(),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "title": "encrypted note" })),
            is_doc_encrypted: Some(true),
            common: Common {
                capture: captures([("note", "/docID")]),
                ..on(Some("db0"))
            },
            ..Default::default()
        }
        .into(),
        rejected_update(None),
        TxnBegin {
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        rejected_update(Some(0)),
        TxnCommit {
            txn: 0,
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Note { body } Note__body_chunk { text } }".into(),
            expected_data: json!({"Note": [{"body": null}], CHUNKS: []}),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
