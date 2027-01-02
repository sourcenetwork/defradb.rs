//! Values past the inline limit are cut into pieces and read back whole or by
//! range through every client (`defra.blob.inline`, `defra.blob.read`,
//! `defra.blob.read.bytes`, `defra.blob.read.slice`, `defra.blob.write.update`,
//! `defra.blob.identity.stored`).

use base64::{engine::general_purpose::STANDARD, Engine as _};
use defra_core::{BlobBody, BlobValue, ListRoot};
use integration_test::actions::{AddCollection, AddDoc, AddView, NewNode, Restart, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::support::{
    add, blob_hash, bytes_of, delta_holds, reads, recording, LARGE, LARGE_UPDATE,
};

#[test]
#[mantra_macros::req_test("defra.blob.read.bytes")]
fn a_large_value_reads_back_whole_with_its_hash_and_size() {
    let value = bytes_of(LARGE);
    let encoded = STANDARD.encode(&value);
    let hash = blob_hash(&value);
    TestCase::from_actions(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "large", "audio": encoded })),
            ..Default::default()
        }
        .into(),
        reads(
            "query { Recording { audio { hash size bytes } } }",
            json!({
                "Recording": [{
                    "audio": { "hash": hash, "size": LARGE, "bytes": encoded }
                }]
            }),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read.slice")]
fn a_range_across_pieces_answers_exactly_its_bytes() {
    let value = bytes_of(LARGE);
    let hash = blob_hash(&value);
    // Starts inside one piece and ends inside a later one.
    let (start, end) = (10_000usize, 150_000usize);
    let expected = STANDARD.encode(&value[start..end]);
    let expected_tail = STANDARD.encode(&value[end..]);
    TestCase::from_actions(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "large", "audio": STANDARD.encode(&value) })),
            ..Default::default()
        }
        .into(),
        reads(
            &format!(
                "query {{ Recording {{ audio {{ hash size bytes(offset: {start}, length: {}) }} }} }}",
                end - start
            ),
            json!({
                "Recording": [{
                    "audio": { "hash": hash, "size": LARGE, "bytes": expected }
                }]
            }),
        )
        .into(),
        reads(
            &format!("query {{ Recording {{ audio {{ bytes(offset: {end}) }} }} }}"),
            json!({
                "Recording": [{ "audio": { "bytes": expected_tail } }]
            }),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.inline")]
fn a_value_at_the_inline_limit_and_one_byte_over_read_the_same_way() {
    let at = bytes_of(65_536);
    let over = bytes_of(65_537);
    let at_encoded = STANDARD.encode(&at);
    let over_encoded = STANDARD.encode(&over);
    let at_hash = blob_hash(&at);
    let over_hash = blob_hash(&over);
    TestCase::from_actions(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "at", "audio": at_encoded })),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "over", "audio": over_encoded })),
            ..Default::default()
        }
        .into(),
        reads(
            "query { Recording(order: {title: ASC}) { title audio { hash size bytes } } }",
            json!({
                "Recording": [
                    { "title": "at", "audio": { "hash": at_hash, "size": 65_536, "bytes": at_encoded } },
                    { "title": "over", "audio": { "hash": over_hash, "size": 65_537, "bytes": over_encoded } },
                ]
            }),
        )
        .into(),
    ])
    .execute();
}

/// The field's block carries the bytes themselves up to the limit, and only the
/// name of the piece list one byte past it.
#[test]
#[mantra_macros::req_test("defra.blob.inline")]
fn a_value_at_the_inline_limit_is_in_its_block_and_one_byte_more_is_not() {
    let at = bytes_of(65_536);
    let over = bytes_of(65_537);
    let inline = BlobValue::inline(at.clone());
    let root = ListRoot::of(b"any root is as long");
    let cut = BlobValue::with_body(BlobValue::inline(over.clone()).id(), BlobBody::Pieces(root))
        .expect("a root names any value");
    let stored = |value: &BlobValue| value.to_cbor().expect("a value encodes").len();
    TestCase::from_actions(vec![
        add("type Recording { title: String audio: Blob copy: Blob }".to_owned()),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({
                "title": "both",
                "audio": STANDARD.encode(&at),
                "copy": STANDARD.encode(&over),
            })),
            ..Default::default()
        }
        .into(),
        delta_holds("audio", stored(&inline)),
        delta_holds("copy", stored(&cut)),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_large_value_reads_through_a_related_record_a_group_and_a_view() {
    let value = bytes_of(LARGE);
    let encoded = STANDARD.encode(&value);
    let hash = blob_hash(&value);
    let tail = LARGE - 9;
    let blob = json!({ "hash": hash, "size": LARGE, "bytes": encoded });
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Recording { title: String audio: Blob } type Album { name: String cover: Blob recording: Recording }"
                .into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "large", "audio": encoded })),
            common: Common {
                capture: captures([("rec", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Album".into(),
            doc_map: Some(json!({ "name": "live", "cover": encoded, "recording": m::r("rec") })),
            ..Default::default()
        }
        .into(),
        reads(
            "query { Album { recording { audio { hash size bytes } } cover { hash size bytes } } }",
            json!({
                "Album": [{ "recording": { "audio": blob }, "cover": blob }]
            }),
        )
        .into(),
        reads(
            "query { Recording(groupBy: [title]) { title GROUP { audio { hash size bytes } } } }",
            json!({
                "Recording": [{ "title": "large", "GROUP": [{ "audio": blob }] }]
            }),
        )
        .into(),
        AddView {
            query: "Recording { title audio { hash size bytes } }".into(),
            sdl: "type RecordingView @storage(mode: OnDemand) { title: String audio: Blob }".into(),
            ..Default::default()
        }
        .into(),
        reads(
            "query { RecordingView { audio { hash size bytes } } }",
            json!({ "RecordingView": [{ "audio": blob }] }),
        )
        .into(),
        AddView {
            query: format!("Recording {{ audio {{ bytes(offset: {tail}, length: 6) }} }}").into(),
            sdl: "type TailView @storage(mode: OnDemand) { audio: Blob }".into(),
            ..Default::default()
        }
        .into(),
        reads(
            "query { TailView { audio { bytes } } }",
            json!({ "TailView": [{ "audio": { "bytes": STANDARD.encode(&value[tail..tail + 6]) } }] }),
        )
        .into(),
        reads(
            "query { TailView { audio { bytes(offset: 4) } } }",
            json!({ "TailView": [{ "audio": { "bytes": STANDARD.encode(&value[tail + 4..tail + 6]) } }] }),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.write.update")]
fn an_update_from_a_large_value_to_another_reads_the_new_one() {
    let first = bytes_of(LARGE);
    let second: Vec<u8> = (0..LARGE_UPDATE).map(|i| ((i * 7) % 251) as u8).collect();
    let second_encoded = STANDARD.encode(&second);
    let second_hash = blob_hash(&second);
    TestCase::from_actions(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "large", "audio": STANDARD.encode(&first) })),
            common: Common {
                capture: captures([("doc0_0", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Recording".into(),
            doc_id: Text::reference("doc0_0"),
            doc_map: json!({ "title": "large", "audio": second_encoded }),
            expected_data: json!({}),
            ..Default::default()
        }
        .into(),
        reads(
            "query { Recording { audio { hash size bytes } } }",
            json!({
                "Recording": [{
                    "audio": { "hash": second_hash, "size": LARGE_UPDATE, "bytes": second_encoded }
                }]
            }),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.write.base64")]
fn a_write_answers_the_bytes_of_a_large_value() {
    let first = bytes_of(LARGE);
    let second: Vec<u8> = (0..LARGE_UPDATE).map(|i| ((i * 7) % 251) as u8).collect();
    let answer = |value: &[u8]| {
        json!({
            "hash": blob_hash(value), "size": value.len(), "bytes": STANDARD.encode(value)
        })
    };
    TestCase::from_actions(vec![
        add(recording(None)),
        reads(
            &format!(
                r#"mutation {{ add_Recording(input: {{title: "talk", audio: "{}"}}) {{ audio {{ hash size bytes }} }} }}"#,
                STANDARD.encode(&first)
            ),
            json!({ "add_Recording": [{ "audio": answer(&first) }] }),
        )
        .into(),
        reads(
            &format!(
                r#"mutation {{ update_Recording(filter: {{title: {{_eq: "talk"}}}}, input: {{audio: "{}"}}) {{ audio {{ hash size bytes }} }} }}"#,
                STANDARD.encode(&second)
            ),
            json!({ "update_Recording": [{ "audio": answer(&second) }] }),
        )
        .into(),
        // The value stays as it is, so its bytes come from the store.
        reads(
            r#"mutation { update_Recording(filter: {title: {_eq: "talk"}}, input: {title: "speech"}) { audio { hash size bytes } } }"#,
            json!({ "update_Recording": [{ "audio": answer(&second) }] }),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.identity.stored")]
fn equal_large_values_in_fields_cut_differently_report_one_identity() {
    let value = bytes_of(LARGE);
    let encoded = STANDARD.encode(&value);
    let hash = blob_hash(&value);
    let blob = json!({ "hash": hash, "size": LARGE, "bytes": encoded });
    TestCase::from_actions(vec![
        add(recording(None)),
        add("type Track { title: String audio: Blob @pieces(min: 4, avg: 4, max: 4) }".to_owned()),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "large", "audio": encoded })),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Track".into(),
            doc_map: Some(json!({ "title": "large", "audio": encoded })),
            ..Default::default()
        }
        .into(),
        reads(
            "query { Recording { audio { hash size bytes } } Track { audio { hash size bytes } } }",
            json!({
                "Recording": [{ "audio": blob }],
                "Track": [{ "audio": blob }],
            }),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.read.bytes")]
fn a_large_value_survives_a_restart() {
    let value = bytes_of(LARGE);
    let encoded = STANDARD.encode(&value);
    let hash = blob_hash(&value);
    TestCase::from_actions(vec![
        NewNode {
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into(),
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "large", "audio": encoded })),
            ..Default::default()
        }
        .into(),
        Restart::default().into(),
        reads(
            "query { Recording { audio { hash size bytes } } }",
            json!({
                "Recording": [{
                    "audio": { "hash": hash, "size": LARGE, "bytes": encoded }
                }]
            }),
        )
        .into(),
    ])
    .execute();
}
