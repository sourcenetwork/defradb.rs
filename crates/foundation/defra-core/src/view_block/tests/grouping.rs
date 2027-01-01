use sha2::{Digest, Sha256};

use super::{cid, view_block_error};
use crate::view_block::{GroupKey, GroupKind, GroupShape, GroupingId, ViewBlockError};

const DOC: [u8; 16] = [0xab; 16];
const OTHER: [u8; 16] = [0xcd; 16];

fn every_kind() -> Vec<GroupKey> {
    vec![
        GroupKey::Source(DOC),
        GroupKey::Root(DOC),
        GroupKey::Host(DOC),
        GroupKey::HostTuple(vec![Some(DOC), None, Some(OTHER)]),
        GroupKey::GroupBy(b"\x12values".to_vec()),
        GroupKey::LensFn(b"lens bytes".to_vec()),
        GroupKey::Collection(cid(6)),
    ]
}

fn shape_of(key: &GroupKey) -> GroupShape {
    match key {
        GroupKey::Source(_) => GroupShape::Source,
        GroupKey::Root(_) => GroupShape::Root,
        GroupKey::Host(_) => GroupShape::Host,
        GroupKey::HostTuple(slots) => GroupShape::HostTuple { hosts: slots.len() },
        GroupKey::GroupBy(_) => GroupShape::GroupBy,
        GroupKey::LensFn(_) => GroupShape::LensFn,
        GroupKey::Collection(id) => GroupShape::Collection(*id),
    }
}

fn refusal(shape: &GroupShape, kind: u64, key: &[u8]) -> ViewBlockError {
    view_block_error(shape.check(kind, key).expect_err("refused"))
}

#[test]
fn tags_are_zero_to_six() {
    let tags: Vec<u8> = every_kind().iter().map(|key| key.kind().tag()).collect();
    assert_eq!(tags, vec![0, 1, 2, 3, 4, 5, 6]);
    for tag in 0..=6u64 {
        assert_eq!(
            u64::from(GroupKind::from_tag(tag).expect("a kind").tag()),
            tag
        );
    }
}

#[test]
fn key_bytes_of_each_kind() {
    let keys: Vec<Vec<u8>> = every_kind().iter().map(GroupKey::key_bytes).collect();
    assert_eq!(keys[0], DOC);
    assert_eq!(keys[1], DOC);
    assert_eq!(keys[2], DOC);
    let mut tuple = vec![0x01];
    tuple.extend_from_slice(&DOC);
    tuple.push(0x00);
    tuple.push(0x01);
    tuple.extend_from_slice(&OTHER);
    assert_eq!(keys[3], tuple);
    assert_eq!(keys[4], Sha256::digest(b"\x12values").to_vec());
    assert_eq!(keys[5], Sha256::digest(b"lens bytes").to_vec());
    assert_eq!(keys[6], cid(6).to_bytes());
}

#[test]
fn unbounded_keys_are_hashed_to_32_bytes() {
    for raw in [vec![], vec![1; 3], vec![2; 10_000]] {
        assert_eq!(GroupKey::GroupBy(raw.clone()).key_bytes().len(), 32);
        assert_eq!(GroupKey::LensFn(raw).key_bytes().len(), 32);
    }
}

#[test]
fn grouping_id_is_sha256_of_tag_and_key() {
    for key in every_kind() {
        let mut input = vec![key.kind().tag()];
        input.extend_from_slice(&key.key_bytes());
        let expected: [u8; 32] = Sha256::digest(&input).into();
        assert_eq!(key.grouping_id(), GroupingId(expected));
    }
}

#[test]
fn the_tag_keeps_kinds_with_one_key_apart() {
    let ids = [
        GroupKey::Source(DOC).grouping_id(),
        GroupKey::Root(DOC).grouping_id(),
        GroupKey::Host(DOC).grouping_id(),
    ];
    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[1], ids[2]);
    assert_ne!(ids[0], ids[2]);
}

#[test]
fn a_missing_host_keeps_tuples_apart() {
    assert_ne!(
        GroupKey::HostTuple(vec![Some(DOC), None]).grouping_id(),
        GroupKey::HostTuple(vec![None, Some(DOC)]).grouping_id()
    );
    assert_ne!(
        GroupKey::HostTuple(vec![Some(DOC)]).grouping_id(),
        GroupKey::HostTuple(vec![Some(DOC), None]).grouping_id()
    );
}

#[test]
fn every_real_group_fits_its_view() {
    for key in every_kind() {
        let shape = shape_of(&key);
        assert!(shape
            .check(u64::from(key.kind().tag()), &key.key_bytes())
            .is_ok());
    }
    let empty_tuple = GroupShape::HostTuple { hosts: 0 };
    assert!(empty_tuple.check(3, &[]).is_ok());
}

#[test]
fn refuses_another_kind_and_unknown_kinds() {
    for key in every_kind() {
        let shape = shape_of(&key);
        let own = u64::from(key.kind().tag());
        for kind in (0..=6)
            .filter(|kind| *kind != own)
            .chain([7, 260, u64::MAX])
        {
            assert!(matches!(
                refusal(&shape, kind, &key.key_bytes()),
                ViewBlockError::WrongKind { kind: k, .. } if k == kind
            ));
        }
    }
}

#[test]
fn refuses_keys_of_the_wrong_form() {
    for shape in [GroupShape::Source, GroupShape::Root, GroupShape::Host] {
        let kind = u64::from(shape.kind().tag());
        for len in [0, 15, 17, 32] {
            assert!(matches!(
                refusal(&shape, kind, &vec![0; len]),
                ViewBlockError::WrongKeyShape { .. }
            ));
        }
    }
    for shape in [GroupShape::GroupBy, GroupShape::LensFn] {
        let kind = u64::from(shape.kind().tag());
        for len in [0, 16, 31, 33] {
            assert!(matches!(
                refusal(&shape, kind, &vec![0; len]),
                ViewBlockError::WrongKeyShape { .. }
            ));
        }
    }
    let collection = GroupShape::Collection(cid(6));
    assert!(matches!(
        refusal(&collection, 6, &cid(7).to_bytes()),
        ViewBlockError::WrongKeyShape { .. }
    ));
}

#[test]
fn refuses_a_tuple_of_the_wrong_shape() {
    let shape = GroupShape::HostTuple { hosts: 2 };
    let two = GroupKey::HostTuple(vec![Some(DOC), None]).key_bytes();
    assert!(shape.check(3, &two).is_ok());
    let three = GroupKey::HostTuple(vec![Some(DOC), None, None]).key_bytes();
    let one = GroupKey::HostTuple(vec![Some(DOC)]).key_bytes();
    let mut bad_marker = two.clone();
    bad_marker[0] = 0x02;
    let truncated = &two[..10];
    for key in [
        three.as_slice(),
        one.as_slice(),
        bad_marker.as_slice(),
        truncated,
    ] {
        assert!(matches!(
            refusal(&shape, 3, key),
            ViewBlockError::WrongKeyShape { kind: 3, .. }
        ));
    }
}
