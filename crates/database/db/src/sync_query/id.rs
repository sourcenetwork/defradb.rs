//! A sync query's ID: the same collection and filter give the same ID on every
//! node (`proofs/lean/SyncQueryEncoding.lean`).

use std::fmt;

use serde_json::{Number, Value};
use sha2::{Digest, Sha256};

use super::leaf::{put_framed, put_uvarint, LEAF_VERSION};

/// What the ID hash starts with, so it can be no other hash's input.
const DOMAIN: &[u8] = b"defradb/sync-query";

/// Tags of the canonical filter encoding, one per kind of JSON value.
const NULL: u8 = 0;
const FALSE: u8 = 1;
const TRUE: u8 = 2;
const INT: u8 = 3;
const UINT: u8 = 4;
const FLOAT: u8 = 5;
const STRING: u8 = 6;
const ARRAY: u8 = 7;
const OBJECT: u8 = 8;

/// A sync query's ID: the SHA-256 of its collection, its canonical filter and
/// its tree's format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct QueryId(pub [u8; 32]);

impl QueryId {
    /// The ID of `filter` on the collection whose ID is `collection_id`.
    pub fn of(collection_id: &str, filter: &Value) -> Self {
        let mut canonical_filter = Vec::new();
        canonical(filter, &mut canonical_filter);
        let mut input = Vec::new();
        put_framed(&mut input, DOMAIN);
        put_framed(&mut input, collection_id.as_bytes());
        put_framed(&mut input, &canonical_filter);
        put_framed(&mut input, &[LEAF_VERSION]);
        put_framed(&mut input, &u64::from(TARGET).to_be_bytes());
        put_framed(&mut input, &(prolly::MAX_CHUNK_BYTES as u64).to_be_bytes());
        Self(Sha256::digest(&input).into())
    }

    /// The ID `text` names: 64 hex characters.
    pub fn parse(text: &str) -> Option<Self> {
        let mut id = [0; 32];
        hex::decode_to_slice(text, &mut id).ok()?;
        Some(Self(id))
    }
}

impl fmt::Display for QueryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

/// The chunk target of every sync query tree.
pub(crate) const TARGET: u32 = 32;

/// Appends the canonical encoding of `value`: a tag, then the value. An
/// object's keys go in byte order, and a number is written as the filter
/// compares it: an integral float as the integer, and `-0.0` as `0`.
pub(crate) fn canonical(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.push(NULL),
        Value::Bool(false) => out.push(FALSE),
        Value::Bool(true) => out.push(TRUE),
        Value::Number(number) => number_canonical(number, out),
        Value::String(text) => {
            out.push(STRING);
            put_framed(out, text.as_bytes());
        }
        Value::Array(items) => {
            out.push(ARRAY);
            put_uvarint(out, items.len() as u64);
            for item in items {
                canonical(item, out);
            }
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_unstable_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            out.push(OBJECT);
            put_uvarint(out, entries.len() as u64);
            for (key, item) in entries {
                put_framed(out, key.as_bytes());
                canonical(item, out);
            }
        }
    }
}

/// 2^63 and 2^64 as floats, the bounds of the integers a float may name.
const TWO_63: f64 = 9_223_372_036_854_775_808.0;
const TWO_64: f64 = 18_446_744_073_709_551_616.0;

fn number_canonical(number: &Number, out: &mut Vec<u8>) {
    if let Some(int) = number.as_i64() {
        return int_canonical(int, out);
    }
    if let Some(uint) = number.as_u64() {
        out.push(UINT);
        return put_uvarint(out, uint);
    }
    let float = number.as_f64().unwrap_or(f64::NAN);
    if float.fract() == 0.0 && (-TWO_63..TWO_63).contains(&float) {
        return int_canonical(float as i64, out);
    }
    if float.fract() == 0.0 && (TWO_63..TWO_64).contains(&float) {
        out.push(UINT);
        return put_uvarint(out, float as u64);
    }
    out.push(FLOAT);
    out.extend_from_slice(&float.to_bits().to_be_bytes());
}

/// A signed integer, zigzag encoded so small magnitudes stay short.
fn int_canonical(int: i64, out: &mut Vec<u8>) {
    out.push(INT);
    put_uvarint(out, ((int << 1) ^ (int >> 63)) as u64);
}
