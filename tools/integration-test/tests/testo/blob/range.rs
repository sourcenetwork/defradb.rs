//! A `Blob` value read whole and by range over HTTP (`defra.blob.range`,
//! `defra.blob.partial.read`, `defra.blob.partial.offline`,
//! `defra.piece.fetch.resume`, `defra.piece.fetch.partial`).

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, BlobGet, ConnectPeers, Kill, KillWhileReading,
    NewNode, PeerInfo, Request, Restart, UpdateDoc,
};
use integration_test::m;
use integration_test::nodes::ProcessBinary;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::peers::{added_by_writer, on, reader_sees_hash, subscribed_peers, READER, WRITER};
use super::support::{add, bytes_of, recording, LARGE};

const HTTP: Option<&[ClientType]> = Some(&[ClientType::RustHttp]);

const POLICY: &str = "
description: a policy whose documents only their owner and their readers read
name: test
resources:
- name: recordings
  permissions:
  - name: delete
  - expr: reader
    name: read
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
";

fn over_http(actions: Vec<Actions>) {
    TestCase {
        client_types: HTTP,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn acting_as(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

/// Adds a recording and captures its ID as `doc`.
fn stores(document: Value, common: Common) -> Actions {
    AddDoc {
        collection: "Recording".into(),
        doc_map: Some(document),
        common: Common {
            capture: captures([("doc", "/docID")]),
            ..common
        },
        ..Default::default()
    }
    .into()
}

fn stored(value: &[u8]) -> Vec<Actions> {
    vec![
        add(recording(None)),
        stores(
            json!({ "title": "talk", "audio": STANDARD.encode(value) }),
            Common::default(),
        ),
    ]
}

/// Reads `audio` of the document captured as `doc`.
fn get(range: Option<&str>, expected: Value) -> BlobGet {
    BlobGet {
        collection: "Recording".into(),
        doc_id: Text::reference("doc"),
        field: "audio".into(),
        range: range.map(str::to_owned),
        expected_data: expected,
        ..Default::default()
    }
}

fn whole(value: &[u8]) -> Value {
    json!({
        "status": 200,
        "contentLength": value.len().to_string(),
        "bytes": STANDARD.encode(value),
    })
}

/// Bytes `first..=last` of `value`.
fn partial(value: &[u8], first: usize, last: usize) -> Value {
    json!({
        "status": 206,
        "contentRange": format!("bytes {first}-{last}/{}", value.len()),
        "contentLength": (last - first + 1).to_string(),
        "bytes": STANDARD.encode(&value[first..=last]),
    })
}

fn refused(status: u16, error: impl Into<Value>) -> Value {
    m::object(json!({ "status": status, "error": error.into() }))
}

#[test]
#[mantra_macros::req_test("defra.blob.range.http")]
fn a_range_the_whole_value_and_a_suffix_answer_their_bytes() {
    let value = bytes_of(LARGE);
    let end = LARGE - 1;
    let mut actions = stored(&value);
    actions.extend([
        get(Some("bytes=0-1023"), partial(&value, 0, 1023)).into(),
        get(Some("bytes=70000-"), partial(&value, 70_000, end)).into(),
        get(Some("bytes=-1024"), partial(&value, LARGE - 1024, end)).into(),
        get(None, whole(&value)).into(),
    ]);
    over_http(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.range.http")]
fn an_empty_value_answers_200_to_a_range() {
    let mut actions = stored(&[]);
    actions.push(get(Some("bytes=0-0"), whole(&[])).into());
    over_http(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.range.http")]
fn a_range_names_the_version_it_reads() {
    let first = bytes_of(LARGE);
    let second: Vec<u8> = first.iter().map(|byte| byte ^ 0xff).collect();
    let mut actions = stored(&first);
    actions.extend([
        Request {
            request: Text::concat([
                Text::from("query { _commits(docID: \""),
                Text::reference("doc"),
                Text::from("\", filter: {fieldName: {_eq: \"_C\"}}) { cid } }"),
            ]),
            common: Common {
                capture: captures([("first", "/data/_commits/0/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Recording".into(),
            doc_id: Text::reference("doc"),
            doc_map: json!({ "audio": STANDARD.encode(&second) }),
            expected_data: json!({}),
            ..Default::default()
        }
        .into(),
        get(Some("bytes=0-1023"), partial(&second, 0, 1023)).into(),
        BlobGet {
            version: Some(Text::reference("first")),
            ..get(Some("bytes=0-1023"), partial(&first, 0, 1023))
        }
        .into(),
    ]);
    over_http(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.range.past_end")]
fn a_range_past_the_end_is_refused_and_one_over_it_is_cut() {
    let value = bytes_of(LARGE);
    let mut actions = stored(&value);
    actions.extend([
        get(
            Some("bytes=204800-"),
            m::object(json!({
                "status": 416,
                "contentRange": "bytes */204800",
                "error": "range not satisfiable: requested 204800-, size 204800",
            })),
        )
        .into(),
        get(
            Some("bytes=204000-999999"),
            partial(&value, 204_000, LARGE - 1),
        )
        .into(),
    ]);
    over_http(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.range.bad")]
fn a_range_no_one_can_read_is_refused_and_another_unit_is_ignored() {
    let value = bytes_of(LARGE);
    let mut actions = stored(&value);
    for range in ["bytes=abc-def", "bytes=5-1", "0-10"] {
        actions.push(
            get(
                Some(range),
                refused(400, format!("invalid range header: {range}")),
            )
            .into(),
        );
    }
    actions.push(get(Some("items=0-10"), whole(&value)).into());
    over_http(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.range.unknown")]
fn an_unknown_document_field_or_collection_answers_404() {
    let unknown = "bae-00000000-0000-5000-8000-000000000000";
    let mut actions = stored(&bytes_of(10));
    actions.extend([
        BlobGet {
            doc_id: unknown.into(),
            ..get(
                None,
                refused(
                    404,
                    format!("document not found or not authorized: {unknown}"),
                ),
            )
        }
        .into(),
        BlobGet {
            field: "bogus".into(),
            ..get(None, refused(404, "field not found: Recording.bogus"))
        }
        .into(),
        BlobGet {
            collection: "Bogus".into(),
            ..get(None, refused(404, "Collection 'Bogus' not found"))
        }
        .into(),
    ]);
    over_http(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.range.unknown")]
fn a_document_the_caller_may_not_read_answers_404() {
    let value = bytes_of(LARGE);
    over_http(vec![
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..acting_as(1)
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from("type Recording @policy(id: \""),
                Text::reference("policy"),
                Text::from("\", resource: \"recordings\") { title: String audio: Blob }"),
            ]),
            ..Default::default()
        }
        .into(),
        stores(
            json!({ "title": "talk", "audio": STANDARD.encode(&value) }),
            Common {
                retry: true,
                ..acting_as(1)
            },
        ),
        BlobGet {
            common: acting_as(2),
            ..get(
                Some("bytes=0-1023"),
                refused(
                    404,
                    m::substring("document not found or not authorized: bae-"),
                ),
            )
        }
        .into(),
        BlobGet {
            common: acting_as(1),
            ..get(Some("bytes=0-1023"), partial(&value, 0, 1023))
        }
        .into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.range.not_blob")]
fn a_string_field_answers_400_and_a_field_with_no_value_404() {
    over_http(vec![
        add(recording(None)),
        stores(json!({ "title": "talk" }), Common::default()),
        BlobGet {
            field: "title".into(),
            ..get(
                None,
                refused(400, "field is not a Blob. Field: Recording.title"),
            )
        }
        .into(),
        get(
            None,
            refused(404, "field has no value. Field: Recording.audio"),
        )
        .into(),
    ]);
}

/// Reads `audio` of the synced document from the node that lacks its pieces.
fn reader_gets(range: &str, expected: Value) -> Actions {
    BlobGet {
        doc_id: Text::reference("doc0_0"),
        common: on(READER),
        ..get(Some(range), expected)
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.read")]
fn a_range_brings_the_pieces_it_lacks_from_a_peer() {
    let value = bytes_of(LARGE);
    let mut actions = subscribed_peers(None, false);
    actions.extend([
        added_by_writer(&value),
        reader_sees_hash(&value),
        reader_gets("bytes=0-1023", partial(&value, 0, 1023)),
        // With nobody left to ask, only stored pieces can answer again.
        Restart {
            stop: true,
            common: on(WRITER),
            ..Default::default()
        }
        .into(),
        reader_gets("bytes=0-1023", partial(&value, 0, 1023)),
    ]);
    over_http(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.offline")]
fn a_range_nobody_reachable_holds_answers_503() {
    let value = bytes_of(LARGE);
    let mut actions = subscribed_peers(None, false);
    actions.extend([
        added_by_writer(&value),
        reader_sees_hash(&value),
        Restart {
            stop: true,
            common: on(WRITER),
            ..Default::default()
        }
        .into(),
        reader_gets(
            "bytes=0-1023",
            refused(
                503,
                m::substring("not available offline. Field: Recording.audio, Version: "),
            ),
        ),
    ]);
    over_http(actions);
}

fn restart(node: &str, stop: bool) -> Actions {
    Restart {
        stop,
        common: on(node),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.resume")]
fn a_restarted_node_keeps_what_it_fetched_and_brings_the_rest() {
    let value = bytes_of(LARGE);
    let mut actions = subscribed_peers(Some((4, 4, 4)), false);
    // A node with no directory keeps nothing across a restart.
    for action in &mut actions {
        if let Actions::NewNode(node) = action {
            node.database_dir = Some(String::new());
        }
    }
    actions.extend([
        added_by_writer(&value),
        reader_sees_hash(&value),
        reader_gets("bytes=0-8191", partial(&value, 0, 8191)),
        // With nobody left to ask, only what the restart kept can answer.
        restart(WRITER, true),
        restart(READER, false),
        reader_gets("bytes=0-8191", partial(&value, 0, 8191)),
        reader_gets(
            "bytes=8192-12287",
            refused(
                503,
                m::substring("not available offline. Field: Recording.audio, Version: "),
            ),
        ),
        restart(WRITER, false),
        ConnectPeers {
            target: WRITER.into(),
            common: on(READER),
            ..Default::default()
        }
        .into(),
        BlobGet {
            doc_id: Text::reference("doc0_0"),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(30_000),
                    ..Default::default()
                }),
                ..on(READER)
            },
            ..get(None, whole(&value))
        }
        .into(),
    ]);
    over_http(actions);
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.partial")]
fn a_value_held_for_another_document_is_still_fetched_for_this_one() {
    let value = bytes_of(LARGE);
    let encoded = STANDARD.encode(&value);
    let mut actions = subscribed_peers(None, false);
    // A node with no directory keeps nothing across a restart.
    for action in &mut actions {
        if let Actions::NewNode(node) = action {
            node.database_dir = Some(String::new());
        }
    }
    let reads_copy = |common: Common, expected: Value| -> Actions {
        BlobGet {
            doc_id: Text::reference("copy"),
            common,
            ..get(Some("bytes=0-1023"), expected)
        }
        .into()
    };
    let sees_local = |talk: bool, copy: bool| -> Actions {
        Request {
            request: "query { Recording(order: {title: ASC}) { title audio { local } } }".into(),
            expected_data: json!({
                "Recording": [
                    { "title": "copy", "audio": { "local": copy } },
                    { "title": "talk", "audio": { "local": talk } },
                ]
            }),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(30_000),
                    ..Default::default()
                }),
                ..on(READER)
            },
            ..Default::default()
        }
        .into()
    };
    actions.extend([
        added_by_writer(&value),
        // The same bytes in a second document.
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({
                "title": "copy",
                "audio": encoded,
            })),
            common: Common {
                capture: captures([("copy", "/docID")]),
                ..on(WRITER)
            },
            ..Default::default()
        }
        .into(),
        sees_local(false, false),
        BlobGet {
            doc_id: Text::reference("doc0_0"),
            common: on(READER),
            ..get(None, whole(&value))
        }
        .into(),
        sees_local(true, false),
        restart(WRITER, true),
        reads_copy(
            on(READER),
            refused(
                503,
                m::substring("not available offline. Field: Recording.audio, Version: "),
            ),
        ),
        restart(WRITER, false),
        ConnectPeers {
            target: WRITER.into(),
            common: on(READER),
            ..Default::default()
        }
        .into(),
        reads_copy(
            Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(30_000),
                    ..Default::default()
                }),
                ..on(READER)
            },
            partial(&value, 0, 1023),
        ),
    ]);
    over_http(actions);
}

/// A port nothing listens on, for a node that must come back on it.
fn free_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .and_then(|socket| socket.local_addr())
        .expect("a free port")
        .port()
}

/// Two joined nodes whose writer is a process on a port of its own, so it can
/// be killed and come back as the same peer. With `dials_back` it dials the
/// reader whenever it starts.
fn killable_writer(dials_back: bool) -> Vec<Actions> {
    let port = free_port().to_string();
    let mut start_args: Vec<Text> = ["--no-p2p=false", "--pinc-bind-port", port.as_str()]
        .map(Into::into)
        .into();
    if dials_back {
        start_args.extend(["--peers".into(), Text::reference("reader")]);
    }
    let mut actions = Vec::new();
    for action in subscribed_peers(Some((4, 4, 4)), false) {
        match action {
            Actions::NewNode(node) if node.common.node() == WRITER => {
                actions.push(
                    PeerInfo {
                        common: Common {
                            capture: captures([("reader", "/addresses/0")]),
                            ..on(READER)
                        },
                        ..Default::default()
                    }
                    .into(),
                );
                actions.push(
                    NewNode {
                        start_args: start_args.clone(),
                        process: Some(ProcessBinary::Rust),
                        database_dir: Some(String::new()),
                        // It keeps its identity here, so it comes back as the same peer.
                        keyring: true,
                        common: on(WRITER),
                        ..Default::default()
                    }
                    .into(),
                );
            }
            action => actions.push(action),
        }
    }
    actions
}

/// The reader reads a part, the writer is killed and started again, and the
/// reader reads on at once.
fn reads_on_after_a_kill(dials_back: bool) {
    let value = bytes_of(LARGE);
    let mut actions = killable_writer(dials_back);
    actions.extend([
        added_by_writer(&value),
        reader_sees_hash(&value),
        reader_gets("bytes=0-8191", partial(&value, 0, 8191)),
        Kill {
            common: on(WRITER),
            ..Default::default()
        }
        .into(),
        Restart {
            common: on(WRITER),
            ..Default::default()
        }
        .into(),
        // The reader was never told that its link is dead.
        reader_gets("bytes=8192-16383", partial(&value, 8192, 16383)),
    ]);
    over_http(actions);
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.retry")]
fn a_peer_killed_and_back_at_once_still_serves_the_rest() {
    reads_on_after_a_kill(false);
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.retry")]
fn a_killed_peer_that_dials_back_serves_the_rest() {
    reads_on_after_a_kill(true);
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.retry")]
fn a_read_under_way_goes_on_when_its_killed_peer_dials_back() {
    let value = bytes_of(LARGE);
    let mut actions = killable_writer(true);
    actions.extend([
        added_by_writer(&value),
        reader_sees_hash(&value),
        reader_gets("bytes=0-8191", partial(&value, 0, 8191)),
        KillWhileReading {
            read: BlobGet {
                doc_id: Text::reference("doc0_0"),
                common: on(READER),
                ..get(Some("bytes=8192-16383"), partial(&value, 8192, 16383))
            },
            // The transport alone takes over ten seconds to give the old link up.
            within_millis: 5_000,
            common: on(WRITER),
            ..Default::default()
        }
        .into(),
    ]);
    over_http(actions);
}
