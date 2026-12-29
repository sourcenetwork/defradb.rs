//! A write that names a value by its hash because its writer may read a
//! document that holds it (`defra.blob.write.claim`, `defra.piece.access.possession`).

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc,
    DeleteDACActorRelationship, DeleteDoc, DisconnectPeers, NewNode, Request, TxnBegin, TxnCommit,
    UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::USER_ACP_POLICY;
use serde_json::{json, Value};

use super::peers::{added_by_writer, on, reader_sees_hash, subscribed_peers, READER, WRITER};
use super::support::{add, blob_hash, bytes_of, LARGE};

const ALICE: u64 = 1;
const BOB: u64 = 2;

fn acting_as(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

/// A private collection with one document of Alice's, captured as `source`.
fn alices_recording(value: &[u8]) -> Vec<Actions> {
    vec![
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..acting_as(ALICE)
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Recording @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { title: String audio: Blob }"#),
            ]),
            common: acting_as(ALICE),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "source", "audio": STANDARD.encode(value) })),
            common: Common {
                capture: captures([("source", "/docID")]),
                ..acting_as(ALICE)
            },
            ..Default::default()
        }
        .into(),
    ]
}

fn names(collection: &str, value: &[u8]) -> AddDoc {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(json!({
            "title": "named",
            "audio": { "hash": blob_hash(value), "size": value.len() },
        })),
        ..Default::default()
    }
}

fn names_as(value: &[u8], seed: u64) -> Actions {
    AddDoc {
        common: acting_as(seed),
        ..names("Recording", value)
    }
    .into()
}

fn refused_as(value: &[u8], common: Common) -> Actions {
    AddDoc {
        expected_error: Some(format!(
            "value not held by this writer. Hash: {}",
            blob_hash(value)
        )),
        common,
        ..names("Recording", value)
    }
    .into()
}

fn bob_reads_source(allowed: bool) -> Actions {
    if allowed {
        AddDACActorRelationship {
            collection: "Recording".into(),
            doc_id: Text::reference("source"),
            relation: "reader".into(),
            target_identity_seed: Some(BOB),
            expected_data: json!({ "existedAlready": false }),
            common: acting_as(ALICE),
            ..Default::default()
        }
        .into()
    } else {
        DeleteDACActorRelationship {
            collection: "Recording".into(),
            doc_id: Text::reference("source"),
            relation: "reader".into(),
            target_identity_seed: Some(BOB),
            expected_data: json!({ "recordFound": true }),
            common: acting_as(ALICE),
            ..Default::default()
        }
        .into()
    }
}

fn delete_source(common: Common) -> Actions {
    DeleteDoc {
        collection: "Recording".into(),
        doc_id: Text::reference("source"),
        common,
        ..Default::default()
    }
    .into()
}

fn reads_named(collection: &str, value: &[u8], common: Common) -> Actions {
    Request {
        request: format!(
            r#"query {{ {collection}(filter: {{title: {{_eq: "named"}}}}) {{ audio {{ hash size bytes }} }} }}"#
        )
        .into(),
        expected_data: json!({
            collection: [{
                "audio": {
                    "hash": blob_hash(value),
                    "size": value.len(),
                    "bytes": STANDARD.encode(value),
                },
            }]
        }),
        common: Common {
            compare: Some(true),
            ..common
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.blob.write.claim")]
fn a_reader_names_the_value_and_nobody_else_does() {
    let value = bytes_of(LARGE);
    let mut actions = alices_recording(&value);
    actions.extend([
        refused_as(&value, acting_as(BOB)),
        refused_as(&value, Common::default()),
        bob_reads_source(true),
        names_as(&value, BOB),
        reads_named("Recording", &value, acting_as(BOB)),
        // What Bob's document names is Bob's: it outlives the source.
        delete_source(acting_as(ALICE)),
        reads_named("Recording", &value, acting_as(BOB)),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.write.claim")]
fn a_revoked_reader_no_longer_names_the_value() {
    let value = bytes_of(LARGE);
    let mut actions = alices_recording(&value);
    actions.extend([
        bob_reads_source(true),
        bob_reads_source(false),
        refused_as(&value, acting_as(BOB)),
        delete_source(acting_as(ALICE)),
        refused_as(&value, acting_as(ALICE)),
    ]);
    TestCase::from_actions(actions).execute();
}

/// A node that signs builds a create's blocks before the write runs.
#[test]
#[mantra_macros::req_test("defra.blob.write.claim")]
fn a_signed_create_names_the_value_its_writer_may_read() {
    let value = bytes_of(LARGE);
    let mut actions: Vec<Actions> = vec![NewNode {
        enable_signing: true,
        ..Default::default()
    }
    .into()];
    actions.extend(alices_recording(&value));
    actions.extend([
        refused_as(&value, acting_as(BOB)),
        bob_reads_source(true),
        names_as(&value, BOB),
        reads_named("Recording", &value, acting_as(BOB)),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.write.claim")]
fn an_update_and_an_explicit_transaction_name_the_value() {
    let value = bytes_of(LARGE);
    let mut actions = alices_recording(&value);
    actions.extend([
        bob_reads_source(true),
        TxnBegin {
            common: acting_as(BOB),
            ..Default::default()
        }
        .into(),
        AddDoc {
            txn: Some(0),
            common: acting_as(BOB),
            ..names("Recording", &value)
        }
        .into(),
        TxnCommit {
            txn: 0,
            common: acting_as(BOB),
            ..Default::default()
        }
        .into(),
        reads_named("Recording", &value, acting_as(BOB)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "empty" })),
            common: Common {
                capture: captures([("empty", "/docID")]),
                ..acting_as(BOB)
            },
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Recording".into(),
            doc_id: Text::reference("empty"),
            doc_map: json!({
                "audio": { "hash": blob_hash(&value), "size": value.len() },
            }),
            common: acting_as(BOB),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"query { Recording(filter: {title: {_eq: "empty"}}) { audio { bytes } } }"#
                .into(),
            expected_data: json!({
                "Recording": [{ "audio": { "bytes": STANDARD.encode(&value) } }]
            }),
            common: Common {
                compare: Some(true),
                ..acting_as(BOB)
            },
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

/// Neither the sizes nor the encryption of the source bind the writer's field.
#[test]
#[mantra_macros::req_test("defra.blob.write.claim")]
fn a_value_stored_another_way_is_cut_again() {
    let value = bytes_of(LARGE);
    let sealed = || AddDoc {
        is_doc_encrypted: Some(true),
        encrypted_fields: Some(vec![]),
        ..names("Sealed", &value)
    };
    TestCase::from_actions(vec![
        add("type Recording { title: String audio: Blob }".into()),
        add("type Small { title: String audio: Blob @pieces(min: 4, avg: 4, max: 4) }".into()),
        add("type Sealed { title: String audio: Blob }".into()),
        add("type Opened { title: String audio: Blob }".into()),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "source", "audio": STANDARD.encode(&value) })),
            common: Common {
                capture: captures([("source", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        names("Small", &value).into(),
        reads_named("Small", &value, Common::default()),
        sealed().into(),
        reads_named("Sealed", &value, Common::default()),
        names("Opened", &value).into(),
        reads_named("Opened", &value, Common::default()),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.piece.access.possession")]
fn a_value_held_in_part_is_named_with_the_pieces_that_are_here() {
    let value = bytes_of(LARGE);
    let head = |title: &str| -> Actions {
        Request {
            request: format!(
                r#"query {{ Recording(filter: {{title: {{_eq: "{title}"}}}}) {{ audio {{ bytes(offset: 0, length: 1024) }} }} }}"#
            )
            .into(),
            expected_data: json!({
                "Recording": [{ "audio": { "bytes": STANDARD.encode(&value[..1024]) } }]
            }),
            common: Common {
                compare: Some(true),
                ..on(READER)
            },
            ..Default::default()
        }
        .into()
    };
    let mut actions = subscribed_peers(Some((4, 4, 4)), false);
    actions.extend([
        added_by_writer(&value),
        reader_sees_hash(&value),
        head("talk"),
        AddDoc {
            common: on(READER),
            ..names("Recording", &value)
        }
        .into(),
        DisconnectPeers {
            targets: vec![READER.into()],
            common: on(WRITER),
            ..Default::default()
        }
        .into(),
        // The pieces the source had here are the new document's too.
        head("named"),
        Request {
            request: r#"query { Recording(filter: {title: {_eq: "named"}}) { audio { bytes } } }"#
                .into(),
            expected_data: Value::Null,
            expected_error: Some("not available offline. Field: Recording.audio".into()),
            common: Common {
                compare: Some(true),
                ..on(READER)
            },
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

/// The re-cut needs every piece of the source, and the reader holds only some.
#[test]
#[mantra_macros::req_test("defra.blob.write.claim")]
fn a_value_stored_another_way_and_held_in_part_is_refused() {
    let value = bytes_of(LARGE);
    let reads = |request: &str, expected_data: Value| -> Actions {
        Request {
            request: request.into(),
            expected_data,
            common: Common {
                compare: Some(true),
                ..on(READER)
            },
            ..Default::default()
        }
        .into()
    };
    let mut actions = subscribed_peers(Some((4, 4, 4)), false);
    actions.extend([
        AddCollection {
            sdl: "type Clip { title: String audio: Blob @pieces(min: 8, avg: 8, max: 8) }"
                .to_owned()
                .into(),
            common: on(READER),
            ..Default::default()
        }
        .into(),
        added_by_writer(&value),
        reader_sees_hash(&value),
        reads(
            r#"query { Recording(filter: {title: {_eq: "talk"}}) { audio { bytes(offset: 0, length: 1024) } } }"#,
            json!({ "Recording": [{ "audio": { "bytes": STANDARD.encode(&value[..1024]) } }] }),
        ),
        AddDoc {
            expected_error: Some(format!(
                "cannot claim a value stored differently whose pieces are not local. Hash: {}",
                blob_hash(&value)
            )),
            common: on(READER),
            ..names("Clip", &value)
        }
        .into(),
        reads("query { Clip { title } }", json!({ "Clip": [] })),
        reads(
            r#"query { Recording(filter: {title: {_eq: "talk"}}) { audio { bytes } } }"#,
            json!({ "Recording": [{ "audio": { "bytes": STANDARD.encode(&value) } }] }),
        ),
        AddDoc {
            common: on(READER),
            ..names("Clip", &value)
        }
        .into(),
        reads_named("Clip", &value, on(READER)),
    ]);
    TestCase::from_actions(actions).execute();
}
