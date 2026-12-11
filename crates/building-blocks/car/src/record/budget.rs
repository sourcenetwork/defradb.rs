//! What a record's decode may hold.
//!
//! A record is a DAG-CBOR map whose values this crate materializes: a document's
//! heads, a header's collection names, a state record's opaque index
//! configuration. An item can be one byte on the wire — a `null`, `false`, an
//! empty string — and tens in memory, so a compact record can declare far more
//! than the section it came in pays for.
//!
//! The rule is one: what decoding a record must hold, its items at
//! [`ITEM_BYTES`] each and its strings' bytes, is at most [`MAX_DECODE`], one
//! section's bytes. The reader refuses a record past it before building any of
//! it, and the writer refuses the same record before writing it, so no archive
//! this crate writes holds a record its reader refuses. The walk that measures it
//! allocates nothing, so the check itself costs the record's bytes once.
//!
//! There is no ratio to the record's length beside it: an item costs at most
//! [`ITEM_BYTES`] plus its string's bytes and takes at least one byte plus those
//! on the wire, so every record's cost is within `ITEM_BYTES ×` its length, and
//! any ratio that wide refuses nothing.

use crate::record::kind::crawl;

/// The memory charged for one decoded item: the widest slot any holder of this
/// crate's records gives it.
///
/// An item can be one byte on the wire — a `null`, `false`, an empty string — and
/// an `Ipld`'s slot is 96 bytes, the widest a record keeps one in. A `String`'s
/// slot is 24 and a `Cid` is held inline in under 96, so the charge is never less
/// than the slot an item takes; a string's bytes are charged on top.
pub(crate) const ITEM_BYTES: u64 = std::mem::size_of::<ipld_core::ipld::Ipld>() as u64;

/// The most one record's decode may be charged: one section's bytes.
///
/// Whatever a record declares for itself, decoding it holds about what the
/// largest section the reader accepts could, however its bytes are shaped.
pub(crate) const MAX_DECODE: u64 = crate::MAX_SECTION as u64;

/// What one record's decode is charged: its items at [`ITEM_BYTES`] each, and
/// every string's bytes.
///
/// `None` where the walk cannot follow the bytes, which no record this crate
/// reads is: a record is DAG-CBOR, and every DAG-CBOR value is walked to its end.
pub(crate) fn cost(bytes: &[u8]) -> Option<u64> {
    let mut cost = 0u64;
    crawl(bytes, |major, len| {
        cost = cost.saturating_add(match major {
            // A string's bytes are copied into the value that holds them.
            2 | 3 => ITEM_BYTES.saturating_add(len),
            _ => ITEM_BYTES,
        });
    })
    .ok()?;
    Some(cost)
}

/// Whether a record of `bytes` may be decoded, and why not when it may not.
///
/// Bytes the walk cannot follow are not refused here: the decoder that follows
/// says what about them is wrong.
pub(crate) fn check(bytes: &[u8]) -> std::result::Result<(), crate::error::Error> {
    match cost(bytes) {
        Some(cost) if cost > MAX_DECODE => Err(crate::error::Error::RecordTooLarge {
            bytes: bytes.len(),
            max: MAX_DECODE,
        }),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ipld_core::ipld::Ipld;
    use proptest::prelude::*;

    use super::*;

    /// Any DAG-CBOR value, nested a few levels.
    fn ipld() -> impl Strategy<Value = Ipld> {
        let leaf = prop_oneof![
            Just(Ipld::Null),
            any::<bool>().prop_map(Ipld::Bool),
            any::<i64>().prop_map(|value| Ipld::Integer(value.into())),
            any::<f64>()
                .prop_filter("DAG-CBOR has no NaN or infinity", |value| value.is_finite())
                .prop_map(Ipld::Float),
            ".{0,40}".prop_map(Ipld::String),
            proptest::collection::vec(any::<u8>(), 0..40).prop_map(Ipld::Bytes),
            any::<[u8; 8]>()
                .prop_map(|seed| { Ipld::Link(crate::record_cid(&seed).expect("cid")) }),
        ];
        leaf.prop_recursive(4, 256, 16, |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 0..16).prop_map(Ipld::List),
                proptest::collection::btree_map(".{0,8}", inner, 0..16)
                    .prop_map(|map: BTreeMap<String, Ipld>| Ipld::Map(map)),
            ]
        })
    }

    proptest! {
        #[test]
        fn no_value_is_charged_past_its_item_slot_a_byte(value in ipld()) {
            // Why the budget has no ratio to the record's length: every item
            // takes a byte of its own on the wire, so no shape is charged more
            // than an item slot for each byte, and a ratio that wide refuses
            // nothing.
            let bytes = serde_ipld_dagcbor::to_vec(&value).expect("encodes");
            let cost = cost(&bytes).expect("a DAG-CBOR value is walked");
            prop_assert!(cost <= ITEM_BYTES * bytes.len() as u64);
        }
    }
}
