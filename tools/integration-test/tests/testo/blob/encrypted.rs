//! Large values in encrypted fields read back like clear ones
//! (`defra.piece.access.encrypted`).

use base64::{engine::general_purpose::STANDARD, Engine as _};
use integration_test::actions::{AddDoc, NewNode, Restart, UpdateDoc};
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
