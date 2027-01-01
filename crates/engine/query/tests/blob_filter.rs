//! A filter on a Blob field compares the value's identity, `{hash, size}`,
//! not the place its bytes are kept (`defra.blob.filter.eq` / `.in`).

use query::mapper::Filter;
use query::DocumentMapping;
use serde_json::{json, Map, Value};

fn mapping() -> DocumentMapping {
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    mapping.add(1, "title");
    mapping.add(2, "audio");
    mapping.add_blob_field("audio");
    mapping
}

fn matches(conditions: Value, audio: Value) -> bool {
    let fields = vec![Some(json!("bafydoc")), Some(json!("talk")), Some(audio)];
    Filter::from_conditions(conditions.as_object().unwrap().clone())
        .matches(&fields, &mapping())
        .expect("the filter evaluates")
}

fn stored(hash: &str, size: i64) -> Value {
    json!({ "hash": hash, "size": size })
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn a_blob_filter_matches_the_value_holding_its_identity() {
    assert!(matches(
        json!({ "audio": { "_eq": stored("bafy", 307200) } }),
        stored("bafy", 307200),
    ));
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn a_blob_filter_misses_another_value() {
    assert!(!matches(
        json!({ "audio": { "_eq": stored("bafz", 307200) } }),
        stored("bafy", 307200),
    ));
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn a_blob_filter_misses_the_same_hash_at_another_size() {
    assert!(!matches(
        json!({ "audio": { "_eq": stored("bafy", 307201) } }),
        stored("bafy", 307200),
    ));
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn a_blob_filter_reads_a_stored_value_whole_against_its_identity() {
    // An inline Blob's JSON projection carries its bytes; they are not compared.
    assert!(matches(
        json!({ "audio": { "_eq": stored("bafy", 307200) } }),
        json!({ "hash": "bafy", "size": 307200, "bytes": "AAECAwQ=" }),
    ));
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn a_blob_equality_never_matches_a_null_field() {
    assert!(!matches(
        json!({ "audio": { "_eq": stored("bafy", 307200) } }),
        Value::Null,
    ));
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.in")]
fn a_blob_filter_matches_any_of_the_identities_it_lists() {
    let listed = json!([stored("bafz", 10), stored("bafy", 307200)]);
    assert!(matches(
        json!({ "audio": { "_in": listed } }),
        stored("bafy", 307200),
    ));
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.in")]
fn a_blob_filter_misses_every_identity_it_does_not_list() {
    let listed = json!([stored("bafz", 10), stored("bafy", 307201)]);
    assert!(!matches(
        json!({ "audio": { "_in": listed } }),
        stored("bafy", 307200),
    ));
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.in")]
fn a_blob_inequality_matches_the_values_it_does_not_list() {
    let listed = json!([stored("bafz", 10)]);
    assert!(matches(
        json!({ "audio": { "_nin": listed } }),
        stored("bafy", 307200),
    ));
    assert!(!matches(
        json!({ "audio": { "_nin": listed } }),
        stored("bafz", 10),
    ));
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn a_blob_filter_compares_an_unmarked_json_field_whole() {
    // A JSON object holding `hash` and `size` keys is not a Blob and keeps
    // comparing whole, so the extra key is a miss.
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    mapping.add(1, "audio");
    let fields = vec![
        Some(json!("bafydoc")),
        Some(json!({ "hash": "bafy", "size": 307200, "note": "kept" })),
    ];
    let filter = Filter::from_conditions(Map::from_iter([(
        "audio".to_string(),
        json!({ "_eq": stored("bafy", 307200) }),
    )]));
    assert!(!filter.matches(&fields, &mapping).expect("evaluates"));
}
