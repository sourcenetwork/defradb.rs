//! Cutting the keyspace into slices a compaction takes one at a time.
//!
//! A manual compaction holds the engine's compaction gate for as long as it
//! runs and cannot be taken back. One call over the whole keyspace would
//! keep every background compaction waiting, and a close waiting, for as long
//! as the store is big. Slices of about [`SLICE_BYTES`] of table data bound
//! both waits, and a caller that must stop does so between two of them.
//!
//! The cuts come from the keys the store holds, not from the shape of its key
//! families: a range too big for a slice is cut halfway, as a number, between
//! the first and the last key in it. Document, version, index and policy keys
//! share prefixes of tens of bytes, so no depth of key prefix could be enough;
//! halving the span between two real keys goes through any prefix at the cost
//! of one step for each halving, and a range of the store takes about
//! `log2(its size / SLICE_BYTES)` of them.

/// A half-open key range `[start, end)`. `None` is the end of the keyspace
/// on that side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slice {
    pub start: Option<Vec<u8>>,
    pub end: Option<Vec<u8>>,
}

/// The table bytes one slice aims at.
pub(super) const SLICE_BYTES: u64 = 64 << 20;

/// How many times one range may be halved before it is left as one slice
/// however big it is. Every halving leaves a key on each side, so a range
/// always ends sooner; this bounds a store whose keys crowd into a few
/// values that no halving of the span between them separates.
const MAX_HALVINGS: usize = 1024;

/// What the plan reads of the store: sizes, and where its keys are.
pub(super) trait Keyspace {
    /// The table bytes in `[start, end)`, as far as the tables say.
    fn size(&self, start: Option<&[u8]>, end: Option<&[u8]>) -> u64;
    /// The first key in `[start, end)`, if it holds any.
    fn first_key(&self, start: Option<&[u8]>, end: Option<&[u8]>) -> Option<Vec<u8>>;
    /// The last key in `[start, end)`, if it holds any.
    fn last_key(&self, start: Option<&[u8]>, end: Option<&[u8]>) -> Option<Vec<u8>>;
}

/// The slices that tile the keyspace, in key order, each holding about
/// `target` table bytes as `keys` reports them. A range that cannot be cut
/// (one key, or no key the store can still see: only deleted ones) stays one
/// slice however big it is.
///
/// The slices cover every key exactly once: the first starts at the start of
/// the keyspace, the last ends at its end, and each starts where the one
/// before ends. Empty ranges are merged into a neighbour, never dropped, so a
/// key written after the sizes were read is still in a slice.
pub(super) fn plan<K>(keys: &K, target: u64) -> Vec<Slice>
where
    K: Keyspace,
{
    let mut leaves = Vec::new();
    split(keys, target, None, None, 0, &mut leaves);
    let mut slices: Vec<Slice> = Vec::new();
    let mut open = 0;
    for (leaf, size) in leaves {
        match slices.last_mut() {
            Some(last) if open + size <= target => {
                last.end = leaf.end;
                open += size;
            }
            _ => {
                slices.push(leaf);
                open = size;
            }
        }
    }
    slices
}

/// Appends the leaves of `[start, end)`, which has been halved `halvings`
/// times.
fn split<K>(
    keys: &K,
    target: u64,
    start: Option<&[u8]>,
    end: Option<&[u8]>,
    halvings: usize,
    leaves: &mut Vec<(Slice, u64)>,
) where
    K: Keyspace,
{
    let size = keys.size(start, end);
    let cut = if size <= target || halvings == MAX_HALVINGS {
        None
    } else {
        keys.first_key(start, end)
            .zip(keys.last_key(start, end))
            .and_then(|(first, last)| cut_between(&first, &last))
    };
    let Some(cut) = cut else {
        leaves.push((
            Slice {
                start: start.map(<[u8]>::to_vec),
                end: end.map(<[u8]>::to_vec),
            },
            size,
        ));
        return;
    };
    split(keys, target, start, Some(&cut), halvings + 1, leaves);
    split(keys, target, Some(&cut), end, halvings + 1, leaves);
}

/// A cut that leaves `first` in the slice before it and `last` in the slice
/// after it, about halfway between them: the average of the two keys read as
/// fractions in base 256. `None` when `first` and `last` are one key.
fn cut_between(first: &[u8], last: &[u8]) -> Option<Vec<u8>> {
    if first >= last {
        return None;
    }
    let width = first.len().max(last.len()) + 1;
    let digit = |key: &[u8], at: usize| u16::from(key.get(at).copied().unwrap_or(0));
    // first + last, a digit at a time from the least significant, with the
    // carry out of the most significant digit kept as the number's top bit.
    let mut sum = vec![0u8; width];
    let mut carry = 0u16;
    for at in (0..width).rev() {
        let digits = digit(first, at) + digit(last, at) + carry;
        sum[at] = digits as u8;
        carry = digits >> 8;
    }
    // Halved, a digit at a time from the most significant.
    let mut cut = vec![0u8; width];
    let mut remainder = carry;
    for at in 0..width {
        let digits = (remainder << 8) | u16::from(sum[at]);
        cut[at] = (digits >> 1) as u8;
        remainder = digits & 1;
    }
    // Trailing zeros are digits the key does not need, and a shorter key
    // sorts before the longer one it is a prefix of.
    while cut.last() == Some(&0) {
        cut.pop();
    }
    // Adjacent keys leave no room between them: the cut is then the last key,
    // which still leaves `first` alone on the left.
    if cut.as_slice() > first && cut.as_slice() <= last {
        Some(cut)
    } else {
        Some(last.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::BTreeMap;

    /// Keys with the table bytes each takes, and a count of what the plan asks.
    struct Model {
        entries: BTreeMap<Vec<u8>, u64>,
        asked: Cell<usize>,
    }

    impl Model {
        fn new(entries: impl IntoIterator<Item = (Vec<u8>, u64)>) -> Self {
            Self {
                entries: entries.into_iter().collect(),
                asked: Cell::new(0),
            }
        }

        fn within<'a>(
            &'a self,
            start: Option<&'a [u8]>,
            end: Option<&'a [u8]>,
        ) -> impl DoubleEndedIterator<Item = (&'a Vec<u8>, &'a u64)> + 'a {
            self.asked.set(self.asked.get() + 1);
            self.entries.iter().filter(move |(key, _)| {
                start.is_none_or(|s| key.as_slice() >= s) && end.is_none_or(|e| key.as_slice() < e)
            })
        }

        fn size_of(&self, slice: &Slice) -> u64 {
            self.within(slice.start.as_deref(), slice.end.as_deref())
                .map(|(_, size)| size)
                .sum()
        }
    }

    impl Keyspace for Model {
        fn size(&self, start: Option<&[u8]>, end: Option<&[u8]>) -> u64 {
            self.within(start, end).map(|(_, size)| size).sum()
        }

        fn first_key(&self, start: Option<&[u8]>, end: Option<&[u8]>) -> Option<Vec<u8>> {
            self.within(start, end).next().map(|(key, _)| key.clone())
        }

        fn last_key(&self, start: Option<&[u8]>, end: Option<&[u8]>) -> Option<Vec<u8>> {
            self.within(start, end)
                .next_back()
                .map(|(key, _)| key.clone())
        }
    }

    fn holds(slice: &Slice, key: &[u8]) -> bool {
        slice.start.as_deref().is_none_or(|start| key >= start)
            && slice.end.as_deref().is_none_or(|end| key < end)
    }

    /// The slices tile the keyspace and every key of `model` is in one.
    fn assert_tiles(slices: &[Slice], model: &Model) {
        assert_eq!(slices.first().unwrap().start, None);
        assert_eq!(slices.last().unwrap().end, None);
        for pair in slices.windows(2) {
            assert!(pair[0].end.is_some(), "only the last slice is unbounded");
            assert_eq!(pair[0].end, pair[1].start, "slices leave no gap or overlap");
        }
        for slice in slices {
            if let (Some(start), Some(end)) = (&slice.start, &slice.end) {
                assert!(start < end, "{start:?} < {end:?}");
            }
        }
        for key in model.entries.keys() {
            let covering = slices.iter().filter(|slice| holds(slice, key)).count();
            assert_eq!(covering, 1, "{key:?}");
        }
    }

    fn key(prefix: &[u8], n: u64) -> Vec<u8> {
        [prefix, &n.to_be_bytes()].concat()
    }

    #[test]
    fn an_empty_store_is_one_slice_over_everything() {
        let model = Model::new([]);
        assert_eq!(
            plan(&model, 100),
            vec![Slice {
                start: None,
                end: None
            }]
        );
    }

    #[test]
    fn a_small_store_is_one_slice() {
        let model = Model::new([
            (b"a".to_vec(), 10),
            (b"m".to_vec(), 10),
            (b"z".to_vec(), 10),
        ]);
        assert_eq!(plan(&model, 100).len(), 1);
    }

    #[test]
    fn slices_tile_the_keyspace_and_each_holds_about_the_target() {
        let model = Model::new(
            (0..=255u8)
                .flat_map(|first| (0..4u8).map(move |second| (vec![first, second * 60, 7], 10))),
        );
        let slices = plan(&model, 100);
        assert_tiles(&slices, &model);
        assert!(slices.len() > 8, "{} slices", slices.len());
        let total: u64 = slices.iter().map(|slice| model.size_of(slice)).sum();
        assert_eq!(total, 10 * model.entries.len() as u64);
        for slice in &slices {
            assert!(model.size_of(slice) <= 100, "{slice:?}");
        }
    }

    /// A document family: every key shares a 70-byte prefix, as the keys of a
    /// collection do under its content-addressed id, and only the eight bytes
    /// after it tell them apart. No bound on the prefix depth could cut it.
    #[test]
    fn one_big_family_under_a_long_common_prefix_is_cut_inside_it() {
        let prefix = [b"d/d/".as_slice(), &[b'x'; 66]].concat();
        let model = Model::new((0..20_000u64).map(|n| (key(&prefix, n * 7919), 1_000)));
        let slices = plan(&model, 256_000);
        assert_tiles(&slices, &model);
        assert!(slices.len() >= 70, "{} slices", slices.len());
        for slice in &slices {
            assert!(model.size_of(slice) <= 256_000, "{slice:?}");
        }
        // A step for each halving of each range, not one for each key.
        assert!(model.asked.get() < 20_000, "{} reads", model.asked.get());
    }

    #[test]
    fn keys_in_far_apart_clusters_are_cut_where_the_keys_are() {
        let cluster = |prefix: &[u8]| -> Vec<(Vec<u8>, u64)> {
            (0..2_000u64).map(|n| (key(prefix, n), 1_000)).collect()
        };
        let model = Model::new(
            cluster(b"a/")
                .into_iter()
                .chain(cluster(b"d/del/"))
                .chain(cluster(&[b"z".as_slice(), &[0xff; 40]].concat())),
        );
        let slices = plan(&model, 100_000);
        assert_tiles(&slices, &model);
        assert!(slices.len() >= 60, "{} slices", slices.len());
        for slice in &slices {
            assert!(model.size_of(slice) <= 100_000, "{slice:?}");
        }
    }

    #[test]
    fn one_key_bigger_than_a_slice_stays_one_slice() {
        let model = Model::new([(b"a".to_vec(), 5_000), (b"b".to_vec(), 10)]);
        let slices = plan(&model, 100);
        assert_tiles(&slices, &model);
        assert_eq!(slices.iter().filter(|s| holds(s, b"a")).count(), 1);
    }

    #[test]
    fn a_range_with_no_key_left_stays_one_slice() {
        // Only deleted keys: the tables still hold bytes, the iterator no key.
        struct Dead;
        impl Keyspace for Dead {
            fn size(&self, _: Option<&[u8]>, _: Option<&[u8]>) -> u64 {
                1_000
            }
            fn first_key(&self, _: Option<&[u8]>, _: Option<&[u8]>) -> Option<Vec<u8>> {
                None
            }
            fn last_key(&self, _: Option<&[u8]>, _: Option<&[u8]>) -> Option<Vec<u8>> {
                None
            }
        }
        assert_eq!(plan(&Dead, 100).len(), 1);
    }

    #[test]
    fn keys_that_are_prefixes_of_each_other_belong_to_a_slice() {
        let model = Model::new([
            (vec![5], 200),
            (vec![5, 0], 1),
            (vec![5, 0, 0], 200),
            (vec![5, 255, 255], 200),
        ]);
        let slices = plan(&model, 100);
        assert_tiles(&slices, &model);
        for key in [&[0][..], &[255, 255, 255, 255]] {
            assert_eq!(
                slices.iter().filter(|s| holds(s, key)).count(),
                1,
                "{key:?}"
            );
        }
    }

    #[test]
    fn a_cut_is_strictly_between_the_keys_it_parts() {
        for (first, last) in [
            (&[1][..], &[1, 0][..]),
            (&[1, 255], &[2]),
            (&[0], &[255, 255, 255]),
            (&[7, 7], &[7, 8]),
            (&[], &[0]),
        ] {
            let cut = cut_between(first, last).unwrap();
            assert!(cut.as_slice() > first, "{first:?} < {cut:?}");
            assert!(cut.as_slice() <= last, "{cut:?} <= {last:?}");
        }
        assert_eq!(cut_between(&[3], &[3]), None);
        assert_eq!(cut_between(&[4], &[3]), None);
    }
}
