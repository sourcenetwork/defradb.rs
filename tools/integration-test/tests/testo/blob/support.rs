//! Shared SDL, values and matchers for the Blob tests.

use defra_core::BlobValue;
use integration_test::actions::{Actions, AddCollection, GetCollections, Request};
use integration_test::m;
use integration_test::scenario::Common;
use serde_json::{json, Value};

/// `Recording` with `audio` cut at `@pieces`.
pub fn recording(sizes: Option<(u32, u32, u32)>) -> String {
    match sizes {
        Some((min, avg, max)) => format!(
            "type Recording {{ title: String audio: Blob @pieces(min: {min}, avg: {avg}, max: {max}) }}"
        ),
        None => "type Recording { title: String audio: Blob }".to_owned(),
    }
}

/// The pieces record a listing answers for a `Blob` field cut at the defaults.
pub fn pieces(min_kib: u32, avg_kib: u32, max_kib: u32) -> Value {
    json!({
        "Cutter": "fastcdc",
        "Version": 1,
        "MinKiB": min_kib,
        "AvgKiB": avg_kib,
        "MaxKiB": max_kib,
    })
}

pub fn add(sdl: String) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

/// An add the node must refuse with `error`.
pub fn refuses(sdl: &str, error: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        expected_error: Some(error.into()),
        ..Default::default()
    }
    .into()
}

/// Lists `collection` and checks the `Kind` of its `field`.
pub fn lists_kind(collection: &str, field: &str, kind: u64) -> Actions {
    GetCollections {
        collection_name: Some(collection.into()),
        filtered: true,
        expected_data: json!({
            "collections": [
                m::object(json!({
                    "Name": collection,
                    "Fields": m::first_where(
                        "Name",
                        field,
                        m::object(json!({ "Name": field, "Kind": kind })),
                    ),
                })),
            ],
        }),
        ..Default::default()
    }
    .into()
}

/// Lists `collection` and checks the pieces record of its `field`, wherever the
/// version puts it: a version sorts its fields by name after `_docID`.
pub fn lists_pieces(collection: &str, field: &str, record: Value) -> Actions {
    GetCollections {
        collection_name: Some(collection.into()),
        filtered: true,
        expected_data: json!({
            "collections": [
                m::object(json!({
                    "Name": collection,
                    "Fields": m::first_where(
                        "Name",
                        field,
                        m::object(json!({ "Name": field, "Pieces": record })),
                    ),
                })),
            ],
        }),
        ..Default::default()
    }
    .into()
}

/// Past the inline limit, so the value is cut.
pub const LARGE: usize = 200 * 1024;

pub fn bytes_of(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

pub fn blob_hash(bytes: &[u8]) -> String {
    BlobValue::inline(bytes.to_vec()).id().to_cid().to_string()
}

/// A query every client must answer with exactly `expected`.
pub fn reads(request: &str, expected: serde_json::Value) -> Request {
    Request {
        request: request.into(),
        expected_data: expected,
        common: Common {
            compare: Some(true),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// A cut value that still fits, in base64, in the one argument the CLI's update
/// takes it as: Linux caps an argument at 128 KiB.
pub const LARGE_UPDATE: usize = 80 * 1024;

/// The one commit of `field` carries `stored` bytes.
pub fn delta_holds(field: &str, stored: usize) -> Actions {
    let encoded = stored.div_ceil(3) * 4;
    reads(
        &format!("query {{ _commits(filter: {{fieldName: {{_eq: \"{field}\"}}}}) {{ delta }} }}"),
        json!({ "_commits": [{ "delta": m::length(encoded as u64) }] }),
    )
    .into()
}
