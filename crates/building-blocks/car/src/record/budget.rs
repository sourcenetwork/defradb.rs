//! What a record's decode may hold.
//!
//! A record is a DAG-CBOR map whose values this crate materializes: a document's
//! heads, a header's collection names, a state record's opaque index
//! configuration. An item can be one byte on the wire — a `null`, `false`, an
//! empty string — and tens in memory, so a compact record can declare far more
//! than the section it came in pays for.
//!
//! The rule is one: what decoding a record must hold — its items at
//! [`ITEM_BYTES`] each, its strings' bytes, and each map's B-tree nodes
//! ([`map_nodes`]) — is at most [`MAX_DECODE`], one section's bytes. The reader refuses a record past it before building any of
//! it, and the writer refuses the same record before writing it, so no archive
//! this crate writes holds a record its reader refuses. The walk that measures it
//! allocates nothing, so the check itself costs the record's bytes once.
//!
//! There is no ratio to the record's length beside it: an item costs at most
//! [`ITEM_BYTES`] plus its string's bytes and takes at least one byte plus those
//! on the wire, and a map's nodes are at most one [`MAP_INTERNAL`] and a fifth
//! of one for each pair, which its head's byte and its pairs' own bytes pay
//! for, so every record's cost is within `ITEM_BYTES + MAP_INTERNAL × 1.1` (1,680 on a 64-bit
//! target) times its length, and any ratio that wide refuses nothing. The Lean
//! model `BackupRecordWalk` proves the bound.

use crate::record::kind::crawl;

/// The memory charged for one decoded item: the widest slot any holder of this
/// crate's records gives it.
///
/// An item can be one byte on the wire — a `null`, `false`, an empty string — and
/// an `Ipld`'s slot is 96 bytes, the widest a record keeps one in. A `String`'s
/// slot is 24 and a `Cid` is held inline in under 96, so the charge is never less
/// than the slot an item takes; a string's bytes are charged on top.
pub(crate) const ITEM_BYTES: u64 = std::mem::size_of::<ipld_core::ipld::Ipld>() as u64;

/// The bytes of one leaf node of a `BTreeMap<String, Ipld>`, the map every
/// opaque value and lens argument list decodes to: eleven key and value slots,
/// its parent link and two counts, rounded to the value's alignment.
pub(crate) const MAP_LEAF: u64 = node_bytes(
    2 * std::mem::size_of::<usize>()
        + 11 * (std::mem::size_of::<String>() + std::mem::size_of::<ipld_core::ipld::Ipld>()),
);

/// The bytes of one internal node: a leaf's, and twelve child links.
pub(crate) const MAP_INTERNAL: u64 =
    node_bytes(MAP_LEAF as usize + 12 * std::mem::size_of::<usize>());

/// The most one byte on the wire is charged: an item's slot, an internal node
/// for a map's head, and a tenth of a node more, which the fifth of a node a
/// map's pair costs takes from its key's and value's bytes.
#[cfg(test)]
const PER_BYTE: u64 = ITEM_BYTES + MAP_INTERNAL + MAP_INTERNAL / 10;

/// `bytes` rounded up to the widest alignment a node's fields have.
const fn node_bytes(bytes: usize) -> u64 {
    let align = std::mem::align_of::<ipld_core::ipld::Ipld>();
    bytes.div_ceil(align).saturating_mul(align) as u64
}

/// The node storage of a map of `len` entries.
///
/// An empty map allocates nothing, and up to eleven entries fit one leaf. Past
/// that, every node but the root holds at least five entries, so a map of `len`
/// entries has at most `1 + len / 5` nodes, each at most an internal node's
/// bytes.
pub(crate) fn map_nodes(len: u64) -> u64 {
    match len {
        0 => 0,
        1..=11 => MAP_LEAF,
        _ => (1 + len / 5).saturating_mul(MAP_INTERNAL),
    }
}

/// The most one record's decode may be charged: one section's bytes.
///
/// Whatever a record declares for itself, decoding it holds about what the
/// largest section the reader accepts could, however its bytes are shaped.
pub(crate) const MAX_DECODE: u64 = crate::MAX_SECTION as u64;

/// What one record's decode is charged: its items at [`ITEM_BYTES`] each,
/// every string's bytes, and every map's nodes.
///
/// A record's own top-level map decodes into a struct and allocates no nodes,
/// so it is charged a little more than it holds; every map inside one is an
/// opaque value's or a lens's arguments, a `BTreeMap` whose nodes are charged.
///
/// `None` where the walk cannot follow the bytes, which no record this crate
/// reads is: a record is DAG-CBOR, and every DAG-CBOR value is walked to its end.
pub(crate) fn cost(bytes: &[u8]) -> Option<u64> {
    let mut cost = 0u64;
    crawl(bytes, |major, len| {
        cost = cost.saturating_add(match major {
            // A string's bytes are copied into the value that holds them.
            2 | 3 => ITEM_BYTES.saturating_add(len),
            // A map's entries live in B-tree nodes of eleven slots each.
            5 => ITEM_BYTES.saturating_add(map_nodes(len)),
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
        Some(charge) if charge > MAX_DECODE => Err(crate::error::Error::RecordTooLarge {
            bytes: bytes.len(),
            charge,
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
        fn no_value_is_charged_past_a_slot_and_a_node_a_byte(value in ipld()) {
            // Why the budget has no ratio to the record's length: every item
            // takes a byte of its own on the wire, so no shape is charged more
            // than `PER_BYTE` for each byte, and a ratio that wide refuses
            // nothing.
            let bytes = serde_ipld_dagcbor::to_vec(&value).expect("encodes");
            let cost = cost(&bytes).expect("a DAG-CBOR value is walked");
            prop_assert!(cost <= PER_BYTE * bytes.len() as u64);
        }
    }
}
