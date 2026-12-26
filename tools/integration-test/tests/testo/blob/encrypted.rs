//! Large values in encrypted fields read back like clear ones
//! (`defra.piece.access.encrypted`).

use base64::{engine::general_purpose::STANDARD, Engine as _};
use defra_core::{BlobBody, BlobValue, ListRoot, PieceKey};
use integration_test::actions::{Actions, AddDoc, NewNode, Restart, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::support::{add, blob_hash, bytes_of, reads, recording, LARGE, LARGE_UPDATE};

fn encrypted_doc(encoded: &str) -> AddDoc {
    AddDoc {
        collection: "Recording".into(),
        doc_map: Some(json!({ "title": "large", "audio": encoded })),
        is_doc_encrypted: Some(true),
        encrypted_fields: Some(vec![]),
        common: Common {
            capture: captures([("doc0_0", "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.piece.access.encrypted")]
fn an_encrypted_large_value_reads_back_whole_and_by_range() {
    let value = bytes_of(LARGE);
    let encoded = STANDARD.encode(&value);
    let hash = blob_hash(&value);
    let (start, end) = (10_000usize, 150_000usize);
    TestCase::from_actions(vec![
        add(recording(None)),
        encrypted_doc(&encoded).into(),
        reads(
            "query { Recording { audio { hash size bytes } } }",
            json!({
                "Recording": [{
                    "audio": { "hash": hash, "size": LARGE, "bytes": encoded }
                }]
            }),
        )
        .into(),
        reads(
            &format!(
                "query {{ Recording {{ audio {{ bytes(offset: {start}, length: {}) }} }} }}",
                end - start
            ),
            json!({
                "Recording": [{ "audio": { "bytes": STANDARD.encode(&value[start..end]) } }]
            }),
        )
        .into(),
        reads(
            &format!("query {{ Recording {{ audio {{ bytes(offset: {end}) }} }} }}"),
            json!({
                "Recording": [{ "audio": { "bytes": STANDARD.encode(&value[end..]) } }]
            }),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.piece.access.encrypted")]
fn an_encrypted_field_and_a_clear_one_report_one_identity() {
    let value = bytes_of(LARGE);
    let encoded = STANDARD.encode(&value);
    let blob = json!({ "hash": blob_hash(&value), "size": LARGE, "bytes": encoded });
    TestCase::from_actions(vec![
        add("type Recording { title: String audio: Blob copy: Blob }".to_owned()),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "large", "audio": encoded, "copy": encoded })),
            is_doc_encrypted: Some(false),
            encrypted_fields: Some(vec!["audio".into()]),
            ..Default::default()
        }
        .into(),
        reads(
            "query { Recording { audio { hash size bytes } copy { hash size bytes } } }",
            json!({ "Recording": [{ "audio": blob, "copy": blob }] }),
        )
        .into(),
    ])
    .execute();
}

/// The one commit of `field` carries `stored` bytes.
fn delta_holds(field: &str, stored: usize) -> Actions {
    let encoded = stored.div_ceil(3) * 4;
    reads(
        &format!("query {{ _commits(filter: {{fieldName: {{_eq: \"{field}\"}}}}) {{ delta }} }}"),
        json!({ "_commits": [{ "delta": m::length(encoded as u64) }] }),
    )
    .into()
}

/// The length shows the value's own key in the encrypted block. The whole read
/// then checks the tag, which stored bytes in the clear would not pass.
#[test]
#[mantra_macros::req_test("defra.piece.access.encrypted")]
fn a_large_value_in_an_encrypted_field_is_sealed_under_its_own_key() {
    let value = bytes_of(LARGE);
    let encoded = STANDARD.encode(&value);
    let id = BlobValue::inline(value).id();
    let root = ListRoot::of(b"any root is as long");
    let block = |body: BlobBody| {
        let value = BlobValue::with_body(id, body).expect("a root names any value");
        value.to_cbor().expect("a value encodes").len()
    };
    let clear = block(BlobBody::Pieces(root));
    let sealed = block(BlobBody::sealed(root, PieceKey::new([7; 32])));
    // The field's key adds a nonce of 12 bytes and a tag of 16 to the block.
    let encrypted = sealed + 28;
    TestCase::from_actions(vec![
        add("type Recording { title: String audio: Blob copy: Blob }".to_owned()),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "large", "audio": encoded, "copy": encoded })),
            is_doc_encrypted: Some(false),
            encrypted_fields: Some(vec!["audio".into()]),
            ..Default::default()
        }
        .into(),
        delta_holds("copy", clear),
        delta_holds("audio", encrypted),
        reads(
            "query { Recording { audio { bytes } } }",
            json!({ "Recording": [{ "audio": { "bytes": encoded } }] }),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.piece.access.encrypted")]
fn an_update_of_an_encrypted_large_value_survives_a_restart() {
    let first = bytes_of(LARGE);
    let second: Vec<u8> = (0..LARGE_UPDATE).map(|i| ((i * 7) % 251) as u8).collect();
    let second_encoded = STANDARD.encode(&second);
    let expected = json!({
        "Recording": [{
            "audio": { "hash": blob_hash(&second), "size": LARGE_UPDATE, "bytes": second_encoded }
        }]
    });
    let query = "query { Recording { audio { hash size bytes } } }";
    TestCase::from_actions(vec![
        NewNode {
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into(),
        add(recording(None)),
        encrypted_doc(&STANDARD.encode(&first)).into(),
        UpdateDoc {
            collection: "Recording".into(),
            doc_id: Text::reference("doc0_0"),
            doc_map: json!({ "title": "large", "audio": second_encoded }),
            expected_data: json!({}),
            ..Default::default()
        }
        .into(),
        reads(query, expected.clone()).into(),
        Restart::default().into(),
        reads(query, expected).into(),
    ])
    .execute();
}
