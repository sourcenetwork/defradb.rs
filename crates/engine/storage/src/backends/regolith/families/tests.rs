//! The family table against the keys the store writes.

use defra_core::view_block::GroupingId;
use proptest::prelude::*;

use super::{entity_len, family_of, keys, Class, Shape, FAMILIES};
use crate::corekv::Key;
use crate::keys::utils::InstanceType;
use crate::keys::{
    deleted_doc_key, doc_key, encode_doc_short_id, DataStoreKey, HeadstorePriorityKey,
    IndexDataStoreKey, ViewEntryCountKey, ViewGroupHeadKey, ViewPositionKey, ViewStagingKey,
    ViewTreeRootKey,
};

/// `namespace` and a key's bytes, as a store namespace writes them.
fn stored(namespace: &[u8], key: &[u8]) -> Vec<u8> {
    [namespace, key].concat()
}

/// Each family's entity ends where the code that builds its keys ends one:
/// at the prefix that code scans the entity by.
#[test]
fn every_entity_ends_where_its_key_builder_ends_it() {
    let mut entities: Vec<Vec<u8>> = Vec::new();
    for id in [1u64, 47, 239, 240, 287, 2287, 2288, u64::MAX] {
        let document = encode_doc_short_id(id);
        entities.push(stored(b"h", &HeadstorePriorityKey::document_prefix(id)));
        entities.push([b"h/r/".as_slice(), &document, b"/"].concat());
    }
    for id in [0u32, 7, 47, 300, u32::MAX] {
        entities.push(IndexDataStoreKey::index_prefix(id, 47));
        entities.push(stored(b"d", &IndexDataStoreKey::index_prefix(id, 47)));
        entities.push(stored(b"d", &IndexDataStoreKey::index_prefix(7, id)));
        entities.push(stored(
            b"d",
            &DataStoreKey::collection_instance_prefix(id, InstanceType::Value),
        ));
    }
    for collection in ["bafkreicollection", "users"] {
        for key in [doc_key(collection, 9), deleted_doc_key(collection, 9)] {
            let key = stored(b"d", &key);
            entities.push(key[..key.len() - encode_doc_short_id(9).len()].to_vec());
        }
        entities.push(format!("d/v/{collection}/").into_bytes());
    }
    for view in [0u32, 7, 47, 240, u32::MAX] {
        for generation in [0u64, 47, 2288, u64::MAX] {
            entities.push(stored(
                b"h",
                &ViewGroupHeadKey::generation_prefix(view, generation),
            ));
            entities.push(stored(
                b"d",
                &ViewPositionKey::generation_prefix(view, generation),
            ));
        }
        entities.push(stored(b"h", &ViewEntryCountKey::view_prefix(view)));
        entities.push(stored(b"h", &ViewTreeRootKey::view_prefix(view)));
    }
    entities.push(b"a/zanzibar/7/rel/users/bae-1/".to_vec());
    entities.push(b"a/acp/users/bae-1/".to_vec());
    for entity in entities {
        for rest in [b"".as_slice(), b"field/cid", b"\x01\xff/"] {
            assert_eq!(
                entity_len(&[entity.as_slice(), rest].concat()),
                Some(entity.len()),
                "{entity:?}"
            );
        }
    }
}

/// A family's start decides its class, and the first family a key starts
/// with is the key's family.
#[test]
fn the_first_family_a_key_starts_with_is_its_family() {
    let cases: [(&[u8], Class); 25] = [
        (b"bm\x01\x55", Class::Ordinary),
        (b"b\x01\x55", Class::ContentAddressed(Shape::Cid)),
        (b"t\x01\x55", Class::ContentAddressed(Shape::Cid)),
        (
            b"fp\x01\x55\x00\x00\x00\x01",
            Class::ContentAddressed(Shape::Part),
        ),
        (b"f\x01\x55", Class::ContentAddressed(Shape::Cid)),
        (b"s/arrival/7/head", Class::Log),
        (b"h/hd/\x01", Class::Ordinary),
        (b"h/hc/1", Class::Ordinary),
        (b"h/rc/1/cid", Class::Ordinary),
        (b"h/p/\x01/", Class::Ordinary),
        (b"h/r/\x01/", Class::Ordinary),
        (b"h/vg/\x01", Class::Ordinary),
        (b"d/d/users/", Class::Ordinary),
        (b"d/del/users/", Class::Ordinary),
        (b"d/v/users/", Class::Ordinary),
        (b"h/vh/\x07/\x03/", Class::Ordinary),
        (b"h/vn/\x07/\x03", Class::Ordinary),
        (b"h/vp/\x07/\x03", Class::Ordinary),
        (b"d/vi/\x07/\x03/", Class::Ordinary),
        (b"d/vt/\x07/\x01\x71", Class::Ordinary),
        (b"d/\x01/\x02/", Class::Ordinary),
        (b"d/index/\x01/\x02/", Class::Ordinary),
        (b"/index/\x01/\x02/", Class::Ordinary),
        (b"a/zanzibar/7/rel/users/bae-1/", Class::Ordinary),
        (b"a/acp/users/bae-1/", Class::Ordinary),
    ];
    for (key, class) in cases {
        assert_eq!(
            family_of(key).map(|family| family.class()),
            Some(class),
            "{key:?}"
        );
    }
    // `d/del/` is the deletion markers' family, not an index of collection
    // `d`: its entity is the collection's name.
    assert_eq!(entity_len(b"d/del/users/\x01"), Some(b"d/del/users/".len()));
    // A view's generation record is one key per view; nothing reads it by entity.
    assert_eq!(entity_len(b"h/vg/\x01"), None);
    for key in [
        b"".as_slice(),
        b"e\x01\x55",
        b"h/f/users/email/cid",
        b"s/seq/doc",
    ] {
        assert!(family_of(key).is_none(), "{key:?}");
    }
}

/// Blocks, block merge markers and the arrival journal are read by key, never
/// by entity; and a key cut short or malformed names no entity.
#[test]
fn keys_without_an_entity_name_none() {
    for key in [
        b"b\x01\x55\x00\x03abc".as_slice(),
        b"bm\x01\x55\x00\x03abc",
        b"fp\x01\x55\x00\x00\x00\x01",
        b"f\x01\x55\x00\x03abc",
        b"t\x01\x55\x00\x03abc",
        b"s/arrival/7/row/00000000000000000001",
        b"h/p/",
        b"h/p/\x00/field/cid",
        b"h/p/\xf0",
        b"h/p/\x01",
        b"h/p/\x01x/",
        b"h/hd/\x01",
        b"h/hc/1",
        b"h/rc/1/cid",
        b"d/d/",
        b"d/d//\x01",
        b"d/",
        b"d/\x01",
        b"d/\x01/\xf9",
        b"d/index/",
        b"d/index/\x01/\xf9",
        b"h/vh/",
        b"h/vh/\x07",
        b"h/vh/\x07/\x03",
        b"h/vn/\x07",
        b"h/vn/\xf0",
        b"d/vi/\x07/",
        b"d/vi/\x07/\x03",
        b"d/vi",
        b"/index/\x01/",
        b"a/zanzibar/policy/7",
        b"a/zanzibar/counter",
        b"a/zanzibar/7/rel/users/",
        b"a/acp/users/",
    ] {
        assert_eq!(entity_len(key), None, "{key:?}");
    }
}

proptest! {
    /// What both readers of the table rely on: an entity found in a prefix
    /// of a key ends inside that prefix, and is the key's entity too.
    #[test]
    fn an_entity_holds_for_every_key_that_extends_its_prefix(key in keys()) {
        for cut in 0..=key.len() {
            if let Some(len) = entity_len(&key[..cut]) {
                prop_assert!(len <= cut);
                prop_assert_eq!(entity_len(&key), Some(len));
            }
        }
    }

    /// A key's family is the first in the table whose start it begins with,
    /// whatever shortcut the lookup takes.
    #[test]
    fn a_key_falls_to_the_first_family_its_start_begins(key in keys()) {
        let first = FAMILIES.iter().find(|family| key.starts_with(family.start));
        prop_assert!(std::ptr::eq(
            family_of(&key).map_or(std::ptr::null(), |family| family),
            first.map_or(std::ptr::null(), |family| family),
        ));
    }
}

/// Every key of the view families is its own family, whatever its grouping
/// ID holds; its entity is (view collection, generation), or the view
/// collection alone for an entry count, and never takes in the grouping ID.
#[test]
fn view_keys_are_their_own_families() {
    for id in [[b'/'; 32], [0; 32], [0xff; 32]].map(GroupingId) {
        for (view, generation) in [(0u32, 0u64), (47, 47), (240, 2288), (u32::MAX, u64::MAX)] {
            let head = stored(b"h", &ViewGroupHeadKey::new(view, generation, id).bytes());
            let head_entity = stored(b"h", &ViewGroupHeadKey::generation_prefix(view, generation));
            assert_eq!(
                family_of(&head).map(|family| family.start),
                Some(&b"h/vh/"[..])
            );
            assert_eq!(entity_len(&head), Some(head_entity.len()));
            assert!(head.starts_with(&head_entity));

            let count = stored(b"h", &ViewEntryCountKey::new(view, generation).bytes());
            let count_entity = stored(b"h", &ViewEntryCountKey::view_prefix(view));
            assert_eq!(
                family_of(&count).map(|family| family.start),
                Some(&b"h/vn/"[..])
            );
            assert_eq!(entity_len(&count), Some(count_entity.len()));
            assert!(count.starts_with(&count_entity));

            let root = stored(b"h", &ViewTreeRootKey::new(view, generation).bytes());
            let root_entity = stored(b"h", &ViewTreeRootKey::view_prefix(view));
            assert_eq!(
                family_of(&root).map(|family| family.start),
                Some(&b"h/vp/"[..])
            );
            assert_eq!(entity_len(&root), Some(root_entity.len()));
            assert!(root.starts_with(&root_entity));

            for index in [0, 47, ViewPositionKey::EMPTY_GROUP_INDEX] {
                let position = stored(
                    b"d",
                    &ViewPositionKey::new(view, generation, id, index).bytes(),
                );
                let position_entity =
                    stored(b"d", &ViewPositionKey::generation_prefix(view, generation));
                assert_eq!(
                    family_of(&position).map(|family| family.start),
                    Some(&b"d/vi/"[..])
                );
                assert_eq!(entity_len(&position), Some(position_entity.len()));
                assert!(position.starts_with(&position_entity));
            }
        }
    }
}

/// Without its row, a position key would fall into the document-value
/// family `d/`: the row must come before it.
#[test]
fn the_position_row_comes_before_document_values() {
    let position = FAMILIES
        .iter()
        .position(|family| family.start == b"d/vi/")
        .unwrap();
    let values = FAMILIES
        .iter()
        .position(|family| family.start == b"d/")
        .unwrap();
    assert!(position < values);
    // No other row's start begins any of the view rows' starts, so nothing
    // else can take their keys.
    for start in [b"h/vh/".as_slice(), b"h/vn/", b"h/vp/", b"d/vi/", b"d/vt/"] {
        for family in FAMILIES.iter().filter(|family| family.start != start) {
            assert!(
                !start.starts_with(family.start) || family.start == b"d/",
                "{:?} begins {start:?}",
                family.start
            );
            assert!(!family.start.starts_with(start), "{:?}", family.start);
        }
    }
}

/// A staging key's entity is the view collection and the header CID, which
/// ends at its own length: a marker key is all entity, and each of its
/// items has the marker's entity (`entity_vt_marker`, `entity_vt_item`).
#[test]
fn a_staging_keys_entity_is_its_view_and_header_cid() {
    let header = cid::Cid::new_v1(
        0x71,
        cid::multihash::Multihash::<64>::wrap(0x12, &[b'/'; 32]).expect("32 bytes fit"),
    );
    for view in [0u32, 7, 47, 240, u32::MAX] {
        let marker = stored(b"d", &ViewStagingKey::marker(view, header).bytes());
        assert_eq!(
            family_of(&marker).map(|family| family.start),
            Some(&b"d/vt/"[..])
        );
        assert_eq!(entity_len(&marker), Some(marker.len()));
        for index in [0u32, 47, u32::MAX] {
            let item = stored(b"d", &ViewStagingKey::item(view, header, index).bytes());
            assert_eq!(entity_len(&item), Some(marker.len()));
        }
        assert_eq!(entity_len(&marker[..marker.len() - 1]), None);
    }
}
