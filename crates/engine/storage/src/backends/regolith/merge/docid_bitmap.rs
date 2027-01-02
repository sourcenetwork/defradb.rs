//! Per-collection DocID bitmaps, written only by blind merges.
//!
//! A document short ID is a bit position. The stored state keeps two growing
//! sets: IDs that were ever present, and IDs whose document was deleted. A
//! live document is present and not deleted, so a count is a difference of
//! set sizes and a membership test is two range searches. Set and delete
//! operands only add bits, which makes every concurrent write commute.

use std::ops::RangeInclusive;

use super::{decode, encode};

const DOCID_BITMAP: u8 = 11;
const DOCID_BITMAP_STATE: u8 = 12;

fn put_uvarint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn take_uvarint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for (index, byte) in bytes.iter().enumerate().take(10) {
        let low = u64::from(byte & 0x7f);
        if index == 9 && low > 1 {
            return None;
        }
        value |= low << (7 * index);
        if byte & 0x80 == 0 {
            *bytes = &bytes[index + 1..];
            return Some(value);
        }
    }
    None
}

/// A set of document short IDs stored as disjoint, inclusive ranges.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bitmap {
    ranges: Vec<RangeInclusive<u64>>,
}

impl Bitmap {
    /// Whether `doc_short_id` is in the set.
    pub fn contains(&self, doc_short_id: u64) -> bool {
        self.ranges
            .binary_search_by(|range| {
                if doc_short_id < *range.start() {
                    std::cmp::Ordering::Greater
                } else if doc_short_id > *range.end() {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    }

    /// Add one ID, coalescing it with adjacent ranges.
    pub fn insert(&mut self, doc_short_id: u64) {
        let mut start = doc_short_id;
        let mut end = doc_short_id;
        let first = self
            .ranges
            .partition_point(|range| *range.end() < start.saturating_sub(1));
        let mut last = first;
        while last < self.ranges.len() && *self.ranges[last].start() <= end.saturating_add(1) {
            start = start.min(*self.ranges[last].start());
            end = end.max(*self.ranges[last].end());
            last += 1;
        }
        self.ranges
            .splice(first..last, std::iter::once(start..=end));
    }

    /// Number of IDs in the set.
    pub fn len(&self) -> u64 {
        self.ranges.iter().fold(0u64, |count, range| {
            count.saturating_add(range.end().saturating_sub(*range.start()).saturating_add(1))
        })
    }

    /// Whether the set has no IDs.
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Add every ID of `other`.
    pub fn union_with(&mut self, other: &Self) {
        if other.ranges.is_empty() {
            return;
        }
        let mut ranges = self
            .ranges
            .iter()
            .chain(&other.ranges)
            .cloned()
            .collect::<Vec<_>>();
        ranges.sort_unstable_by_key(|range| *range.start());
        let mut merged: Vec<RangeInclusive<u64>> = Vec::with_capacity(ranges.len());
        for range in ranges {
            if let Some(last) = merged.last_mut() {
                if *range.start() <= last.end().saturating_add(1) {
                    *last = *last.start()..=(*last.end()).max(*range.end());
                    continue;
                }
            }
            merged.push(range);
        }
        self.ranges = merged;
    }

    /// The IDs in both sets.
    pub fn intersection(&self, other: &Self) -> Self {
        let mut result = Self::default();
        let (mut left, mut right) = (0, 0);
        while let (Some(a), Some(b)) = (self.ranges.get(left), other.ranges.get(right)) {
            let start = *a.start().max(b.start());
            let end = *a.end().min(b.end());
            if start <= end {
                result.ranges.push(start..=end);
            }
            if a.end() < b.end() {
                left += 1;
            } else {
                right += 1;
            }
        }
        result
    }

    /// The IDs in this set that are not in `other`.
    pub fn difference(&self, other: &Self) -> Self {
        let mut result = Self::default();
        let mut right = 0;
        for range in &self.ranges {
            // `None` once a cut reaches the range's end: `end + 1` cannot
            // stand for "nothing left" when the end is `u64::MAX`.
            let mut start = Some(*range.start());
            let end = *range.end();
            while right < other.ranges.len()
                && start.is_some_and(|start| *other.ranges[right].end() < start)
            {
                right += 1;
            }
            let mut index = right;
            while let Some(from) = start {
                let Some(cut) = other.ranges.get(index).filter(|cut| *cut.start() <= end) else {
                    break;
                };
                let (cut_start, cut_end) = (*cut.start(), *cut.end());
                if from < cut_start {
                    result.ranges.push(from..=end.min(cut_start - 1));
                }
                start = if cut_end >= end {
                    None
                } else {
                    Some(from.max(cut_end + 1))
                };
                index += 1;
            }
            if let Some(start) = start.filter(|start| *start <= end) {
                result.ranges.push(start..=end);
            }
        }
        result
    }

    fn encode_body(&self, body: &mut Vec<u8>) {
        put_uvarint(body, self.ranges.len() as u64);
        for range in &self.ranges {
            put_uvarint(body, *range.start());
            put_uvarint(body, *range.end());
        }
    }

    fn decode_body(bytes: &mut &[u8]) -> Option<Self> {
        let count = usize::try_from(take_uvarint(bytes)?).ok()?;
        if count > bytes.len() / 2 {
            return None;
        }
        let mut ranges = Vec::with_capacity(count);
        let mut previous_end: Option<u64> = None;
        for _ in 0..count {
            let start = take_uvarint(bytes)?;
            let end = take_uvarint(bytes)?;
            if start == 0 || start > end {
                return None;
            }
            if let Some(previous_end) = previous_end {
                if start <= previous_end.saturating_add(1) {
                    return None;
                }
            }
            previous_end = Some(end);
            ranges.push(start..=end);
        }
        Some(Self { ranges })
    }
}

/// The persisted state behind one collection's DocID bitmap.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocIDBitmapState {
    present: Bitmap,
    deleted: Bitmap,
}

impl DocIDBitmapState {
    /// Add a live document ID.
    pub fn insert(&mut self, doc_short_id: u64) {
        self.present.insert(doc_short_id);
    }

    /// Mark a document ID deleted.
    pub fn delete(&mut self, doc_short_id: u64) {
        self.deleted.insert(doc_short_id);
    }

    /// The live documents: present and not deleted.
    pub fn live(&self) -> Bitmap {
        self.present.difference(&self.deleted)
    }

    fn merge_operand(&mut self, operand: &Self) {
        self.present.union_with(&operand.present);
        self.deleted.union_with(&operand.deleted);
    }

    fn encode_state(&self) -> Vec<u8> {
        let mut body = Vec::new();
        self.present.encode_body(&mut body);
        self.deleted.encode_body(&mut body);
        encode(DOCID_BITMAP_STATE, &body)
    }

    fn decode_state(bytes: &[u8]) -> Option<Self> {
        let (DOCID_BITMAP_STATE, mut body) = decode(bytes)? else {
            return None;
        };
        let present = Bitmap::decode_body(&mut body)?;
        let deleted = Bitmap::decode_body(&mut body)?;
        body.is_empty().then_some(Self { present, deleted })
    }

    fn encode_operand(&self) -> Vec<u8> {
        let mut body = Vec::new();
        self.present.encode_body(&mut body);
        self.deleted.encode_body(&mut body);
        encode(DOCID_BITMAP, &body)
    }

    fn decode_operand(bytes: &[u8]) -> Option<Self> {
        let (DOCID_BITMAP, mut body) = decode(bytes)? else {
            return None;
        };
        let present = Bitmap::decode_body(&mut body)?;
        let deleted = Bitmap::decode_body(&mut body)?;
        body.is_empty().then_some(Self { present, deleted })
    }
}

/// The live set of an absent or encoded bitmap value.
pub fn live_documents(value: Option<&[u8]>) -> Option<Bitmap> {
    match value {
        Some(bytes) => Some(DocIDBitmapState::decode_state(bytes)?.live()),
        None => Some(Bitmap::default()),
    }
}

/// A blind merge operand marking one document live.
pub fn mark_live(doc_short_id: u64) -> Vec<u8> {
    let mut state = DocIDBitmapState::default();
    state.insert(doc_short_id);
    state.encode_operand()
}

/// A blind merge operand marking one document deleted.
pub fn mark_deleted(doc_short_id: u64) -> Vec<u8> {
    let mut state = DocIDBitmapState::default();
    state.delete(doc_short_id);
    state.encode_operand()
}

/// A blind merge operand for a complete bitmap state.
pub fn operand_from_ids(
    present: impl IntoIterator<Item = u64>,
    deleted: impl IntoIterator<Item = u64>,
) -> Vec<u8> {
    let mut state = DocIDBitmapState::default();
    for doc_short_id in present {
        state.insert(doc_short_id);
    }
    for doc_short_id in deleted {
        state.delete(doc_short_id);
    }
    state.encode_operand()
}

/// A complete stored state holding exactly these IDs, written as one value by
/// the rebuild an open runs before any writer exists. Every later merge folds
/// onto it: `full` decodes a base as a state.
pub fn state_from_ids(
    present: impl IntoIterator<Item = u64>,
    deleted: impl IntoIterator<Item = u64>,
) -> Vec<u8> {
    let mut state = DocIDBitmapState::default();
    for doc_short_id in present {
        state.insert(doc_short_id);
    }
    for doc_short_id in deleted {
        state.delete(doc_short_id);
    }
    state.encode_state()
}

pub(super) fn full(base: Option<&[u8]>, operands: &[&[u8]]) -> Option<Vec<u8>> {
    let mut state = match base {
        Some(bytes) => DocIDBitmapState::decode_state(bytes)?,
        None => DocIDBitmapState::default(),
    };
    for operand in operands {
        state.merge_operand(&DocIDBitmapState::decode_operand(operand)?);
    }
    Some(state.encode_state())
}

pub(super) fn fold(left: &[u8], right: &[u8]) -> Option<Vec<u8>> {
    let mut state = DocIDBitmapState::decode_operand(left)?;
    state.merge_operand(&DocIDBitmapState::decode_operand(right)?);
    Some(state.encode_operand())
}

pub(super) fn touches() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use regolith::MergeOperator;

    use super::{live_documents, mark_deleted, mark_live, operand_from_ids, put_uvarint, Bitmap};
    use crate::merge::DefraMergeOperator;

    #[test]
    fn bitmap_ranges_are_canonical_and_support_set_operations() {
        let mut bitmap = Bitmap::default();
        for id in [1, 2, 4, 8, 9, 10] {
            bitmap.insert(id);
        }
        assert!(bitmap.contains(2));
        assert!(!bitmap.contains(3));
        assert_eq!(bitmap.len(), 6);

        let mut other = Bitmap::default();
        for id in [2, 3, 9, 11] {
            other.insert(id);
        }
        assert_eq!(bitmap.intersection(&other).len(), 2);
        assert_eq!(bitmap.difference(&other).len(), 4);
        bitmap.union_with(&other);
        assert_eq!(bitmap.len(), 8);
    }

    #[test]
    fn difference_removes_an_id_at_the_top_of_the_range() {
        let mut live = Bitmap::default();
        let mut deleted = Bitmap::default();
        for id in [u64::MAX - 1, u64::MAX] {
            live.insert(id);
        }
        deleted.insert(u64::MAX);
        let rest = live.difference(&deleted);
        assert!(!rest.contains(u64::MAX));
        assert!(rest.contains(u64::MAX - 1));
        assert_eq!(rest.len(), 1);
        deleted.insert(u64::MAX - 1);
        assert!(live.difference(&deleted).is_empty());
    }

    #[test]
    fn malformed_range_count_is_rejected_before_allocation() {
        let mut body = Vec::new();
        put_uvarint(&mut body, 1_000_000);
        assert!(Bitmap::decode_body(&mut body.as_slice()).is_none());
    }

    #[test]
    fn live_value_is_present_minus_deleted() {
        let operand = operand_from_ids([2, 3, 5], [3, 4]);
        let value = DefraMergeOperator::default()
            .full_merge(b"d/docid-bitmap/1/", None, &[&operand])
            .unwrap();
        let live = live_documents(Some(&value)).unwrap();
        assert!(live.contains(2));
        assert!(!live.contains(3));
        assert!(!live.contains(4));
        assert!(live.contains(5));
        assert_eq!(live.len(), 2);
    }

    #[test]
    fn merge_order_does_not_change_live_documents() {
        let operands = [mark_live(7), mark_deleted(7), mark_live(8), mark_deleted(9)];
        let refs = operands.iter().map(Vec::as_slice).collect::<Vec<_>>();
        let forward = DefraMergeOperator::default()
            .full_merge(b"d/docid-bitmap/1/", None, &refs)
            .unwrap();
        let reverse_refs = refs.iter().rev().copied().collect::<Vec<_>>();
        let reverse = DefraMergeOperator::default()
            .full_merge(b"d/docid-bitmap/1/", None, &reverse_refs)
            .unwrap();
        assert_eq!(forward, reverse);
        let live = live_documents(Some(&forward)).unwrap();
        assert!(!live.contains(7));
        assert!(live.contains(8));
        assert_eq!(live.len(), 1);
    }

    #[test]
    fn docid_bitmap_operands_obey_the_engine_contract() {
        use regolith::testing::proptest::prelude::*;

        fn ids() -> impl Strategy<Value = u64> + Clone {
            1u64..=u64::from(u16::MAX)
        }

        fn operands() -> impl Strategy<Value = Vec<u8>> + Clone {
            (ids(), any::<bool>()).prop_map(|(id, deleted)| {
                if deleted {
                    mark_deleted(id)
                } else {
                    mark_live(id)
                }
            })
        }

        fn bases() -> impl Strategy<Value = Vec<u8>> {
            proptest::collection::vec((ids(), any::<bool>()), 0..8).prop_map(|entries| {
                let mut present = Vec::new();
                let mut deleted = Vec::new();
                for (id, is_deleted) in entries {
                    if is_deleted {
                        deleted.push(id);
                    } else {
                        present.push(id);
                    }
                }
                let operand = operand_from_ids(present, deleted);
                DefraMergeOperator::default()
                    .full_merge(b"d/docid-bitmap/1/", None, &[&operand])
                    .unwrap()
            })
        }

        let result = regolith::testing::check_merge_operator(
            &DefraMergeOperator::default(),
            Just(b"d/docid-bitmap/1/".to_vec()),
            bases(),
            operands(),
        )
        .unwrap();
        assert!(result.folds > 0);

        let touches = regolith::testing::check_touches(
            &DefraMergeOperator::default(),
            Just(b"d/docid-bitmap/1/".to_vec()),
            operands(),
            proptest::collection::vec(0u32..8, 0..3),
        )
        .unwrap();
        assert!(touches.folds > 0);
    }
}
