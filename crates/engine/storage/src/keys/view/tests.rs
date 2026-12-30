//! The view keys read back, sort by their pieces, and keep apart from each
//! other and from a collection's document values (`ViewStateKeys`).

use defra_core::view_block::GroupingId;
use proptest::prelude::*;

use super::{
    ViewEntryCountKey, ViewGroupHeadKey, ViewPositionKey, ViewStagingKey, ViewTreeRootKey,
};
use crate::corekv::Key;
use crate::keys::utils::{InstanceType, SEPARATOR};
use crate::keys::DataStoreKey;

/// Short IDs at every width the ordered uvarint takes, and one that is the
/// separator byte.
const IDS: [u64; 8] = [0, 1, 47, 239, 240, 2287, 2288, u64::MAX];

/// A grouping ID made of separators, as a hash may be.
const SEPARATORS: GroupingId = GroupingId([SEPARATOR; 32]);

fn grouping_ids() -> impl Strategy<Value = GroupingId> {
    prop_oneof![
        Just(SEPARATORS),
        Just(GroupingId([0; 32])),
        Just(GroupingId([0xff; 32])),
        any::<[u8; 32]>().prop_map(GroupingId),
    ]
}

fn ids() -> impl Strategy<Value = u64> {
    prop_oneof![proptest::sample::select(IDS.to_vec()), any::<u64>()]
}

fn collections() -> impl Strategy<Value = u32> {
    prop_oneof![
        proptest::sample::select(vec![0u32, 47, 239, 240, 2288, u32::MAX]),
        any::<u32>(),
    ]
}

/// `value` in a marker byte and `width` big-endian bytes, whether or not it
/// needs that many.
fn long_form(value: u64, width: usize) -> Vec<u8> {
    let mut bytes = vec![0xF7 + width as u8];
    bytes.extend_from_slice(&value.to_be_bytes()[8 - width..]);
    bytes
}

#[test]
fn a_number_in_more_bytes_than_it_needs_is_refused() {
    let long = [
        long_form(7, 1),
        long_form(240, 1),
        long_form(2287, 2),
        long_form(2288, 3),
        long_form(7, 8),
    ];
    for number in long {
        let count = |view: &[u8], generation: &[u8]| {
            [ViewEntryCountKey::START, view, b"/", generation].concat()
        };
        assert!(ViewEntryCountKey::parse(&count(&[7], &[3])).is_some());
        assert_eq!(ViewEntryCountKey::parse(&count(&number, &[3])), None);
        assert_eq!(ViewEntryCountKey::parse(&count(&[7], &number)), None);

        let mut position = ViewPositionKey::group_prefix(7, 3, &SEPARATORS);
        position.extend_from_slice(&number);
        assert_eq!(ViewPositionKey::parse(&position), None);

        let head = [ViewGroupHeadKey::START, &number, b"/", &[3], b"/", &[0; 32]].concat();
        assert_eq!(ViewGroupHeadKey::parse(&head), None);
    }
}

proptest! {
    #[test]
    fn a_key_that_reads_is_the_one_its_writer_writes(
        view in proptest::collection::vec(any::<u8>(), 1..9),
        generation in proptest::collection::vec(any::<u8>(), 1..9),
    ) {
        let bytes = [ViewEntryCountKey::START, &view, b"/", &generation].concat();
        if let Some(key) = ViewEntryCountKey::parse(&bytes) {
            prop_assert_eq!(key.bytes(), bytes);
        }
    }

    #[test]
    fn a_group_head_key_reads_back(
        view in collections(),
        generation in ids(),
        id in grouping_ids(),
    ) {
        let key = ViewGroupHeadKey::new(view, generation, id);
        prop_assert_eq!(ViewGroupHeadKey::parse(&key.bytes()), Some(key));
        prop_assert!(key.bytes().starts_with(&ViewGroupHeadKey::generation_prefix(view, generation)));
    }

    #[test]
    fn an_entry_count_key_reads_back(view in collections(), generation in ids()) {
        let key = ViewEntryCountKey::new(view, generation);
        prop_assert_eq!(ViewEntryCountKey::parse(&key.bytes()), Some(key));
        prop_assert!(key.bytes().starts_with(&ViewEntryCountKey::view_prefix(view)));
    }

    #[test]
    fn a_tree_root_key_reads_back(view in collections(), generation in ids()) {
        let key = ViewTreeRootKey::new(view, generation);
        prop_assert_eq!(ViewTreeRootKey::parse(&key.bytes()), Some(key));
        prop_assert!(key.bytes().starts_with(&ViewTreeRootKey::view_prefix(view)));
        prop_assert!(ViewEntryCountKey::parse(&key.bytes()).is_none());
    }

    #[test]
    fn a_position_key_reads_back(
        view in collections(),
        generation in ids(),
        id in grouping_ids(),
        index in any::<u32>(),
    ) {
        let key = ViewPositionKey::new(view, generation, id, index);
        prop_assert_eq!(ViewPositionKey::parse(&key.bytes()), Some(key));
        prop_assert!(key.bytes().starts_with(&ViewPositionKey::group_prefix(view, generation, &id)));
        prop_assert!(key.bytes().starts_with(&ViewPositionKey::generation_prefix(view, generation)));
    }

    /// Keys of one family never read as another's, and a key with bytes
    /// added or taken away reads as nothing.
    #[test]
    fn a_key_reads_only_as_itself(
        view in collections(),
        generation in ids(),
        id in grouping_ids(),
        index in any::<u32>(),
    ) {
        let head = ViewGroupHeadKey::new(view, generation, id).bytes();
        let count = ViewEntryCountKey::new(view, generation).bytes();
        let position = ViewPositionKey::new(view, generation, id, index).bytes();
        for key in [&head, &count, &position] {
            let parsed = [
                ViewGroupHeadKey::parse(key).is_some(),
                ViewEntryCountKey::parse(key).is_some(),
                ViewPositionKey::parse(key).is_some(),
            ];
            prop_assert_eq!(parsed.iter().filter(|parsed| **parsed).count(), 1);
            let longer = [key.as_slice(), b"\x00"].concat();
            prop_assert!(ViewGroupHeadKey::parse(&longer).is_none());
            prop_assert!(ViewEntryCountKey::parse(&longer).is_none());
            prop_assert!(ViewPositionKey::parse(&longer).is_none());
            prop_assert!(ViewGroupHeadKey::parse(&key[..key.len() - 1]).is_none());
            prop_assert!(ViewPositionKey::parse(&key[..key.len() - 1]).is_none());
        }
    }

    /// One group's positions read in output index order, the reserved empty
    /// entry last; groups in grouping ID order.
    #[test]
    fn positions_sort_by_group_then_index(
        view in collections(),
        generation in ids(),
        first in grouping_ids(),
        second in grouping_ids(),
        low in any::<u32>(),
        high in any::<u32>(),
    ) {
        let (low, high) = (low.min(high), low.max(high));
        let at = |id, index| ViewPositionKey::new(view, generation, id, index).bytes();
        prop_assert_eq!(at(first, low).cmp(&at(first, high)), low.cmp(&high));
        prop_assert!(at(first, high) <= at(first, ViewPositionKey::EMPTY_GROUP_INDEX));
        if first < second {
            prop_assert!(at(first, ViewPositionKey::EMPTY_GROUP_INDEX) < at(second, 0));
        }
    }

    /// One generation's prefix holds none of another generation's or
    /// another view's keys.
    #[test]
    fn generation_prefixes_are_disjoint(
        view in collections(),
        other_view in collections(),
        generation in ids(),
        other_generation in ids(),
        id in grouping_ids(),
        index in any::<u32>(),
    ) {
        prop_assume!((view, generation) != (other_view, other_generation));
        let head = ViewGroupHeadKey::new(other_view, other_generation, id).bytes();
        let position = ViewPositionKey::new(other_view, other_generation, id, index).bytes();
        prop_assert!(!head.starts_with(&ViewGroupHeadKey::generation_prefix(view, generation)));
        prop_assert!(!position.starts_with(&ViewPositionKey::generation_prefix(view, generation)));
        if view != other_view {
            let count = ViewEntryCountKey::new(other_view, other_generation).bytes();
            prop_assert!(!count.starts_with(&ViewEntryCountKey::view_prefix(view)));
        }
    }
}

/// One group's prefix holds none of another group's keys, even when the
/// grouping IDs share every byte but the last.
#[test]
fn group_prefixes_are_disjoint() {
    let mut other = SEPARATORS;
    other.0[31] = 0;
    let prefix = ViewPositionKey::group_prefix(7, 3, &SEPARATORS);
    for index in [0, 1, ViewPositionKey::EMPTY_GROUP_INDEX] {
        assert!(!ViewPositionKey::new(7, 3, other, index)
            .bytes()
            .starts_with(&prefix));
        assert!(ViewPositionKey::new(7, 3, SEPARATORS, index)
            .bytes()
            .starts_with(&prefix));
    }
}

/// A collection's document-value prefix `d/[Coll]/` never starts a position
/// key, nor a position key's start one of its keys: the namespace's
/// families stay apart.
#[test]
fn collection_prefixes_never_meet_position_keys() {
    let position = [
        b"d".as_slice(),
        &ViewPositionKey::new(0, 0, GroupingId([0; 32]), 0).bytes(),
    ]
    .concat();
    for collection in [0u32, 1, 47, 118, 239, 240, 2287, 2288, u32::MAX] {
        for instance in [InstanceType::Value, InstanceType::Priority] {
            let prefix = [
                b"d".as_slice(),
                &DataStoreKey::collection_instance_prefix(collection, instance),
            ]
            .concat();
            assert!(!position.starts_with(&prefix), "{collection}");
            assert!(!prefix.starts_with(b"d/vi/"), "{collection}");
        }
    }
}

/// Bytes that are not a whole key of the family read as nothing.
#[test]
fn malformed_keys_read_as_nothing() {
    let id = [SEPARATOR; 32];
    for bytes in [
        b"".as_slice(),
        b"/vh/",
        b"/vh/\x07",
        b"/vh/\x07/",
        b"/vh/\x07/\x03",
        b"/vh/\x07\x03/",
        b"/vh/\xf0",
    ] {
        assert!(ViewGroupHeadKey::parse(bytes).is_none(), "{bytes:?}");
    }
    let head = [b"/vh/\x07/\x03/".as_slice(), &id[..31]].concat();
    assert!(ViewGroupHeadKey::parse(&head).is_none());
    for bytes in [
        b"/vn/".as_slice(),
        b"/vn/\x07",
        b"/vn/\x07/",
        b"/vn/\x07\x03",
        b"/vn/\x07/\xf0",
        b"/vh/\x07/\x03",
        b"/vn/\xfc\x01\x00\x00\x00\x00/\x03",
    ] {
        assert!(ViewEntryCountKey::parse(bytes).is_none(), "{bytes:?}");
    }
    let position = [b"/vi/\x07/\x03/".as_slice(), &id].concat();
    assert!(ViewPositionKey::parse(&position).is_none());
    assert!(ViewPositionKey::parse(&[position.as_slice(), b"/"].concat()).is_none());
    assert!(ViewPositionKey::parse(&[position.as_slice(), b"\x01"].concat()).is_none());
    let too_large = [position.as_slice(), b"/\xfc\x01\x00\x00\x00\x00"].concat();
    assert!(ViewPositionKey::parse(&too_large).is_none());
}

/// A CID over `digest`, as a header CID is: CIDv1, DAG-CBOR, SHA-256.
fn header_cid(digest: [u8; 32]) -> cid::Cid {
    cid::Cid::new_v1(
        0x71,
        cid::multihash::Multihash::<64>::wrap(0x12, &digest).expect("32 bytes fit"),
    )
}

proptest! {
    /// A marker and an item key read back, the marker never as an item, and
    /// both start with the view's staging prefix; only the item starts with
    /// the version's item prefix (`readVt_marker`, `readVt_item`,
    /// `isMarker_item`).
    #[test]
    fn a_staging_key_reads_back_as_a_marker_or_an_item(
        view in collections(),
        digest in any::<[u8; 32]>(),
        index in any::<u32>(),
    ) {
        let header = header_cid(digest);
        let marker = ViewStagingKey::marker(view, header);
        let item = ViewStagingKey::item(view, header, index);
        prop_assert_eq!(ViewStagingKey::parse(&marker.bytes()), Some(marker));
        prop_assert_eq!(ViewStagingKey::parse(&item.bytes()), Some(item));
        prop_assert!(marker.is_marker());
        prop_assert!(!item.is_marker());
        prop_assert_ne!(marker.bytes(), item.bytes());
        let prefix = ViewStagingKey::view_prefix(view);
        prop_assert!(marker.bytes().starts_with(&prefix));
        prop_assert!(item.bytes().starts_with(&ViewStagingKey::items_prefix(view, &header)));
        prop_assert!(!marker.bytes().starts_with(&ViewStagingKey::items_prefix(view, &header)));
        let longer = [item.bytes().as_slice(), b"\x00"].concat();
        prop_assert!(ViewStagingKey::parse(&longer).is_none());
    }

    /// The range under one version's marker holds that version's keys and no
    /// other's (`vt_range_exact_marker`, `vt_range_exact_item`).
    #[test]
    fn a_versions_range_holds_only_its_keys(
        view in collections(),
        first in any::<[u8; 32]>(),
        second in any::<[u8; 32]>(),
        index in any::<u32>(),
    ) {
        prop_assume!(first != second);
        let (first, second) = (header_cid(first), header_cid(second));
        let range = ViewStagingKey::marker(view, first).bytes();
        prop_assert!(!ViewStagingKey::marker(view, second).bytes().starts_with(&range));
        prop_assert!(!ViewStagingKey::item(view, second, index).bytes().starts_with(&range));
    }
}
