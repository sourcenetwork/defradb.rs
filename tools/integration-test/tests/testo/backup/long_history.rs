//! A document with a long history exported and imported
//! (`defra.backup.car.export.long_history`): a history longer than an export
//! writes from memory is written in segments, and the file still holds every
//! block after the blocks it names and gives back the same document.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, ExportBackup, ImportBackup, NewNode, Request, VerifyBackup,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// Updates one request makes.
const PER_REQUEST: usize = 100;
/// Requests of updates: 1200 updates, 2402 blocks with the create, more than
/// an export writes from memory.
const REQUESTS: usize = 12;
const UPDATES: usize = PER_REQUEST * REQUESTS;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// One request updating the journal `PER_REQUEST` times, the entries
/// `first..first + PER_REQUEST`.
fn updates(first: usize) -> Actions {
    let mut parts = vec![Text::from("mutation {")];
    for day in first..first + PER_REQUEST {
        parts.push(Text::from(format!(r#" u{day}: update_Journal(docID: ""#)));
        parts.push(Text::reference("journal"));
        parts.push(Text::from(format!(
            r#"", input: {{entry: "day {day}"}}) {{ _docID }}"#
        )));
    }
    parts.push(Text::from(" }"));
    Request {
        request: Text::concat(parts),
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

/// The journal on `node`: its last entry, its versions and every commit of
/// it.
fn the_journal(node: &str) -> [Actions; 2] {
    [
        Request {
            request: r#"query { Journal { entry _version { cid } } }"#.into(),
            expected_data: json!({ "Journal": [{
                "entry": format!("day {}", UPDATES),
                "_version": m::r("versions"),
            }] }),
            common: on(node),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("journal"),
                Text::from(r#"") { cid } }"#),
            ]),
            expected_data: json!({ "_commits": m::length(2 + 2 * UPDATES as u64) }),
            common: on(node),
            ..Default::default()
        }
        .into(),
    ]
}

/// A document updated far more often than an export writes from memory
/// exports whole: the file verifies, every block after the blocks it names,
/// and imported into an empty node gives back the same document, head and
/// commits.
#[test]
#[mantra_macros::req_test("defra.backup.car.export.long_history")]
fn a_document_with_a_long_history_exports_and_imports_whole() {
    let mut journal = on("db0");
    journal.capture = captures([("journal", "/docID")]);
    let mut versions = on("db0");
    versions.capture = captures([("versions", "/data/Journal/0/_version")]);
    let mut actions: Vec<Actions> = vec![
        NewNode {
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Journal { entry: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Journal".into(),
            doc_map: Some(json!({ "entry": "day 0" })),
            common: journal,
            ..Default::default()
        }
        .into(),
    ];
    actions.extend((0..REQUESTS).map(|request| updates(1 + request * PER_REQUEST)));
    actions.push(
        Request {
            request: "query { Journal { _version { cid } } }".into(),
            expected_data: json!({ "Journal": [{ "_version": m::length(1 + UPDATES as u64) }] }),
            common: versions,
            ..Default::default()
        }
        .into(),
    );
    actions.extend(the_journal("db0"));
    actions.extend([
        ExportBackup {
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        VerifyBackup {
            expected_data: json!({ "verified": 1 }),
            ..Default::default()
        }
        .into(),
        NewNode {
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    actions.extend(the_journal("db1"));
    TestCase {
        client_types: Some(RUST),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}
