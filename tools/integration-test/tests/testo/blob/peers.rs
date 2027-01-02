//! Two nodes: a value's pieces are fetched by the reader when it reads them
//! (`defra.blob.partial.visible`, `defra.blob.partial.read`,
//! `defra.blob.partial.offline`, `defra.blob.partial.local`,
//! `defra.piece.access.encrypted`).

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::shared::{EventType, Lens, LensModule, Topic};
use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddDoc, AddLens, AddView, ConnectPeers,
    DisconnectPeers, GetCollections, NewNode, PeerReadSpec, RefreshViews, Request, Restart,
    SetPeerReadValues, WaitForPeersEvents,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::support::{add, blob_hash, bytes_of, recording, LARGE};

pub(super) const READER: &str = "db0";
pub(super) const WRITER: &str = "db1";

/// A short value that stays inline in its field's block.
const SHORT: usize = 100;

pub(super) fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// Two nodes subscribed to `Recording` and joined on its topic.
pub(super) fn subscribed_peers(sizes: Option<(u32, u32, u32)>, kms: bool) -> Vec<Actions> {
    let mut actions: Vec<Actions> = Vec::new();
    for node in [READER, WRITER] {
        actions.push(
            NewNode {
                network: true,
                kms,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in [READER, WRITER] {
        actions.push(
            AddCollection {
                sdl: recording(sizes).into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollectionSubscription {
                collections: vec!["Recording".into()],
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        GetCollections {
            collection_name: Some("Recording".into()),
            filtered: true,
            common: Common {
                node: Some(WRITER.into()),
                capture: captures([("collection", "/collections/0/CollectionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(READER),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: WRITER.into(),
            common: on(READER),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            topics: Some(vec![Topic {
                topic: Text::reference("collection"),
                peers: vec![WRITER.into()],
            }]),
            event_type: Some(EventType::Joined),
            millis: Some(10_000),
            common: on(READER),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

/// The writer adds one document whose `audio` holds `value`.
pub(super) fn added_by_writer(value: &[u8]) -> Actions {
    AddDoc {
        collection: "Recording".into(),
        doc_map: Some(json!({
            "title": "talk",
            "audio": STANDARD.encode(value),
        })),
        common: Common {
            capture: captures([("doc0_0", "/docID")]),
            ..on(WRITER)
        },
        ..Default::default()
    }
    .into()
}

/// The reader waits for the synced value's hash and size, with no pieces local.
pub(super) fn reader_sees_hash(value: &[u8]) -> Actions {
    Request {
        request: "query { Recording { title audio { hash size local } } }".into(),
        expected_data: json!({
            "Recording": [{
                "title": "talk",
                "audio": { "hash": blob_hash(value), "size": value.len(), "local": false },
            }]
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
}

fn reader_reads(request: &str, expected: Value, expected_error: Option<&str>) -> Actions {
    Request {
        request: request.into(),
        expected_data: expected,
        expected_error: expected_error.map(str::to_owned),
        common: Common {
            compare: Some(true),
            ..on(READER)
        },
        ..Default::default()
    }
    .into()
}

fn reader_sees_local(value: &[u8], local: bool) -> Actions {
    Request {
        request: "query { Recording { audio { hash size local } } }".into(),
        expected_data: json!({
            "Recording": [{
                "audio": { "hash": blob_hash(value), "size": value.len(), "local": local },
            }]
        }),
        common: Common {
            compare: Some(true),
            ..on(READER)
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.visible")]
fn a_synced_value_shows_its_hash_before_its_pieces() {
    let value = bytes_of(LARGE);
    let mut actions = subscribed_peers(None, false);
    actions.push(added_by_writer(&value));
    actions.push(reader_sees_hash(&value));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.read")]
fn a_read_fetches_the_pieces_it_lacks() {
    let value = bytes_of(LARGE);
    let encoded = STANDARD.encode(&value);
    let mut actions = subscribed_peers(None, false);
    actions.push(added_by_writer(&value));
    actions.push(reader_sees_hash(&value));
    // One read is enough: the pieces come from the writer during it.
    actions.push(reader_reads(
        "query { Recording { title audio { bytes } } }",
        json!({
            "Recording": [{ "title": "talk", "audio": { "bytes": encoded } }]
        }),
        None,
    ));
    actions.push(reader_sees_local(&value, true));
    actions.push(
        DisconnectPeers {
            targets: vec![READER.into()],
            common: on(WRITER),
            ..Default::default()
        }
        .into(),
    );
    actions.push(reader_reads(
        "query { Recording { audio { bytes } } }",
        json!({ "Recording": [{ "audio": { "bytes": encoded } }] }),
        None,
    ));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.read")]
fn a_range_read_fetches_only_its_pieces() {
    // Cut in more than one piece, so a range leaves pieces unfetched.
    let value = bytes_of(LARGE);
    let encoded = STANDARD.encode(&value);
    let head = STANDARD.encode(&value[..1024]);
    let mut actions = subscribed_peers(Some((4, 4, 4)), false);
    actions.push(added_by_writer(&value));
    actions.push(reader_sees_hash(&value));
    actions.push(reader_reads(
        "query { Recording { audio { bytes(offset: 0, length: 1024) } } }",
        json!({ "Recording": [{ "audio": { "bytes": head } }] }),
        None,
    ));
    actions.push(reader_sees_local(&value, false));
    actions.push(reader_reads(
        "query { Recording { audio { bytes } } }",
        json!({ "Recording": [{ "audio": { "bytes": encoded } }] }),
        None,
    ));
    actions.push(reader_sees_local(&value, true));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.peer_read_validator.piece")]
fn a_value_the_app_refuses_does_not_arrive() {
    let value = bytes_of(LARGE);
    let encoded = STANDARD.encode(&value);
    let head = STANDARD.encode(&value[..1024]);
    let lets = |titles: &[&str]| -> Actions {
        SetPeerReadValues {
            values: titles.iter().map(|title| (*title).to_owned()).collect(),
            common: on(WRITER),
            ..Default::default()
        }
        .into()
    };
    let mut actions: Vec<Actions> = Vec::new();
    for mut action in subscribed_peers(Some((4, 4, 4)), false) {
        if let Actions::NewNode(node) = &mut action {
            if node.common.node() == WRITER {
                node.peer_read = Some(Box::new(PeerReadSpec {
                    collection: "Recording".into(),
                    field: "title".into(),
                }));
            }
        }
        actions.push(action);
    }
    actions.push(lets(&["talk"]));
    actions.push(added_by_writer(&value));
    actions.push(reader_sees_hash(&value));
    actions.push(reader_reads(
        "query { Recording { audio { bytes(offset: 0, length: 1024) } } }",
        json!({ "Recording": [{ "audio": { "bytes": head } }] }),
        None,
    ));
    actions.push(lets(&[]));
    actions.push(reader_reads(
        "query { Recording { title audio { bytes } } }",
        Value::Null,
        Some("not available offline. Field: Recording.audio, Version: "),
    ));
    actions.push(reader_reads(
        "query { Recording { audio { bytes(offset: 0, length: 1024) } } }",
        json!({ "Recording": [{ "audio": { "bytes": head } }] }),
        None,
    ));
    actions.push(lets(&["talk"]));
    actions.push(reader_reads(
        "query { Recording { audio { bytes } } }",
        json!({ "Recording": [{ "audio": { "bytes": encoded } }] }),
        None,
    ));
    TestCase {
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.offline")]
fn a_value_nobody_reachable_holds_is_an_offline_error() {
    let value = bytes_of(LARGE);
    let mut actions = subscribed_peers(None, false);
    actions.push(added_by_writer(&value));
    actions.push(reader_sees_hash(&value));
    actions.push(
        Restart {
            stop: true,
            common: on(WRITER),
            ..Default::default()
        }
        .into(),
    );
    actions.push(reader_reads(
        "query { Recording { title audio { bytes } } }",
        Value::Null,
        Some("not available offline. Field: Recording.audio, Version: "),
    ));
    actions.push(reader_reads(
        "query { Recording { title audio { local } } }",
        json!({ "Recording": [{ "title": "talk", "audio": { "local": false } }] }),
        None,
    ));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.local")]
fn an_uploaded_value_and_a_short_one_are_local() {
    let large = bytes_of(LARGE);
    let short = bytes_of(SHORT);
    let actions: Vec<Actions> = vec![
        NewNode::default().into(),
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({
                "title": "large",
                "audio": STANDARD.encode(&large),
            })),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({
                "title": "short",
                "audio": STANDARD.encode(&short),
            })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording(order: {title: ASC}) { title audio { hash size local } } }"
                .into(),
            expected_data: json!({
                "Recording": [
                    {
                        "title": "large",
                        "audio": { "hash": blob_hash(&large), "size": LARGE, "local": true },
                    },
                    {
                        "title": "short",
                        "audio": { "hash": blob_hash(&short), "size": SHORT, "local": true },
                    },
                ]
            }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.local")]
fn a_synced_short_value_is_local() {
    let value = bytes_of(SHORT);
    let encoded = STANDARD.encode(&value);
    let mut actions = subscribed_peers(None, false);
    actions.push(added_by_writer(&value));
    actions.push(
        Request {
            request: "query { Recording { title audio { hash size local bytes } } }".into(),
            expected_data: json!({
                "Recording": [{
                    "title": "talk",
                    "audio": {
                        "hash": blob_hash(&value),
                        "size": SHORT,
                        "local": true,
                        "bytes": encoded,
                    },
                }]
            }),
            common: Common {
                compare: Some(true),
                eventually: Some(Eventually {
                    timeout_millis: Some(30_000),
                    ..Default::default()
                }),
                ..on(READER)
            },
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.piece.access.encrypted")]
fn an_encrypted_value_is_fetched_too() {
    let value = bytes_of(LARGE);
    let encoded = STANDARD.encode(&value);
    let mut actions = subscribed_peers(None, true);
    actions.push(
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "talk", "audio": encoded })),
            is_doc_encrypted: Some(true),
            encrypted_fields: Some(vec![]),
            common: Common {
                retry: true,
                capture: captures([("doc0_0", "/docID")]),
                ..on(WRITER)
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(reader_sees_hash(&value));
    actions.push(reader_reads(
        "query { Recording { audio { bytes } } }",
        json!({ "Recording": [{ "audio": { "bytes": encoded } }] }),
        None,
    ));
    actions.push(reader_sees_local(&value, true));
    TestCase::from_actions(actions).execute();
}

/// Go's Blob has no members, so it has no such views.
fn on_rust(actions: Vec<Actions>) {
    TestCase {
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// The reader reads `clip` of `ClipView`, whose bytes only the writer holds.
fn reader_reads_the_clip(value: &[u8]) -> Actions {
    reader_reads(
        "query { ClipView { clip { hash size bytes } } }",
        json!({
            "ClipView": [{
                "clip": {
                    "hash": blob_hash(value), "size": value.len(), "bytes": STANDARD.encode(value),
                }
            }]
        }),
        None,
    )
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.read")]
fn a_view_that_renames_a_value_brings_its_pieces() {
    let value = bytes_of(LARGE);
    let mut actions = subscribed_peers(None, false);
    actions.extend([
        AddView {
            query: "Recording { clip: audio { hash size bytes } }".into(),
            sdl: "type ClipView @storage(mode: OnDemand) { clip: Blob }".into(),
            common: on(READER),
            ..Default::default()
        }
        .into(),
        added_by_writer(&value),
        reader_sees_hash(&value),
        reader_reads_the_clip(&value),
    ]);
    on_rust(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.read")]
fn a_view_through_a_lens_brings_the_pieces_of_the_document_it_read() {
    let value = bytes_of(LARGE);
    let mut actions = subscribed_peers(None, false);
    actions.extend([
        AddLens {
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({ "src": "audio", "dst": "clip" }),
                    path: "bin/lenses/copy.wasm".into(),
                }]),
            },
            common: Common {
                capture: captures([("lens", "/lensID")]),
                ..on(READER)
            },
            ..Default::default()
        }
        .into(),
        AddView {
            query: "Recording { audio { hash size bytes } }".into(),
            sdl: "type ClipView @storage(mode: OnDemand) { clip: Blob }".into(),
            transform_cid: Some(Text::reference("lens")),
            common: on(READER),
            ..Default::default()
        }
        .into(),
        added_by_writer(&value),
        reader_sees_hash(&value),
        reader_reads_the_clip(&value),
    ]);
    on_rust(actions);
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.local")]
fn a_materialized_view_answers_the_local_it_was_refreshed_with() {
    on_rust(vec![
        NewNode::default().into(),
        add(recording(None)),
        AddView {
            query: "Recording { audio { hash size local } }".into(),
            sdl: "type LocalView @storage(mode: Dagless) { audio: Blob }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "audio": STANDARD.encode(bytes_of(LARGE)) })),
            ..Default::default()
        }
        .into(),
        RefreshViews::default().into(),
        Request {
            request: "query { LocalView { audio { size local } } }".into(),
            expected_data: json!({
                "LocalView": [{ "audio": { "size": LARGE, "local": true } }]
            }),
            ..Default::default()
        }
        .into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.local")]
fn a_view_answers_the_local_its_source_selects() {
    let value = bytes_of(LARGE);
    let mut actions = subscribed_peers(None, false);
    for (name, members, mode) in [
        ("StoredLocalView", "local", "Dagless"),
        ("LiveLocalView", "local", "OnDemand"),
        ("StoredHashView", "hash size", "Dagless"),
        ("LiveHashView", "hash size", "OnDemand"),
    ] {
        actions.push(
            AddView {
                query: format!("Recording {{ audio {{ {members} }} }}").into(),
                sdl: format!("type {name} @storage(mode: {mode}) {{ audio: Blob }}").into(),
                common: on(READER),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(added_by_writer(&value));
    actions.push(reader_sees_hash(&value));
    actions.push(
        RefreshViews {
            common: on(READER),
            ..Default::default()
        }
        .into(),
    );
    for (name, local) in [
        ("StoredLocalView", json!(false)),
        ("LiveLocalView", json!(false)),
        ("StoredHashView", Value::Null),
        ("LiveHashView", Value::Null),
    ] {
        actions.push(reader_reads(
            &format!("query {{ {name} {{ audio {{ local }} }} }}"),
            json!({ name: [{ "audio": { "local": local } }] }),
            None,
        ));
    }
    on_rust(actions);
}
