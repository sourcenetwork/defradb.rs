//! Writers and readers of the pieces the view keys are built from.

use defra_core::view_block::GroupingId;

use super::GROUPING_ID_LEN;
use crate::keys::utils::{encode_uvarint_ascending, read_uvarint, SEPARATOR};

/// `start`, the view collection, a separator, the generation and a
/// separator: the entity the prefix extractor cuts for a generation-scoped
/// family, and the range a generation's local state is deleted by.
pub(super) fn generation_prefix(start: &[u8], view_collection: u32, generation: u64) -> Vec<u8> {
    let mut buf = view_prefix(start, view_collection);
    buf = encode_uvarint_ascending(buf, generation);
    buf.push(SEPARATOR);
    buf
}

/// `start`, the view collection and a separator.
pub(super) fn view_prefix(start: &[u8], view_collection: u32) -> Vec<u8> {
    let mut buf = start.to_vec();
    buf = encode_uvarint_ascending(buf, u64::from(view_collection));
    buf.push(SEPARATOR);
    buf
}

/// The greatest uvarint written in two bytes. Every one-byte and two-byte
/// form is the only one of its value; a longer form is only written above it.
const MAX_TWO_BYTES: u64 = 2287;

/// The uvarint `bytes` starts with and what follows it, or `None` when it is
/// not in the form `encode_uvarint_ascending` writes: a value in more bytes
/// than it needs would read back as a key whose bytes are others.
pub(super) fn uvarint(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let (width, value) = read_uvarint(bytes)?;
    let shortest = bytes[0] < 0xF8 || (value > MAX_TWO_BYTES && bytes[1] != 0);
    shortest.then_some((value, &bytes[width..]))
}

/// A uvarint that fits a `u32`, and what follows it.
pub(super) fn uvarint_u32(bytes: &[u8]) -> Option<(u32, &[u8])> {
    let (value, rest) = uvarint(bytes)?;
    Some((u32::try_from(value).ok()?, rest))
}

/// The separator `bytes` must start with, and what follows it.
pub(super) fn separator(bytes: &[u8]) -> Option<&[u8]> {
    bytes.strip_prefix(&[SEPARATOR])
}

/// A grouping ID, taken by its length whatever its bytes hold, and what
/// follows it.
pub(super) fn grouping_id(bytes: &[u8]) -> Option<(GroupingId, &[u8])> {
    let (id, rest) = bytes.split_first_chunk::<GROUPING_ID_LEN>()?;
    Some((GroupingId(*id), rest))
}

/// The view collection and generation after a family's start, each followed
/// by a separator, and what follows them.
pub(super) fn view_and_generation(rest: &[u8]) -> Option<(u32, u64, &[u8])> {
    let (view_collection, rest) = uvarint_u32(rest)?;
    let (generation, rest) = uvarint(separator(rest)?)?;
    Some((view_collection, generation, separator(rest)?))
}
