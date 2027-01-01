use std::collections::BTreeMap;

use cid::Cid;
use ipld_core::ipld::Ipld;

use super::{cid, cid_v0, view_block_error};
use crate::block::{DAG_CBOR_CODEC, SHA2_256_CODE};
use crate::block_encode::{Sink, UNSIGNED};
use crate::view_block::cbor;
use crate::view_block::{GroupHeader, GroupKey, GroupKind, GroupShape, ViewBlockError};

fn header(parents: Vec<Cid>) -> GroupHeader {
    GroupHeader {
        kind: 0,
        key: vec![7; 16],
        priority: 3,
        count: 2,
        parents,
        root: Some(cid(9)),
        view: cid(1),
    }
}

/// The header as an IPLD map, parents as given: what `serde_ipld_dagcbor`
/// writes for it sorts the map keys but leaves the parents' order alone.
fn ipld(header: &GroupHeader) -> BTreeMap<String, Ipld> {
    BTreeMap::from([
        ("key".to_owned(), Ipld::Bytes(header.key.clone())),
        ("kind".to_owned(), Ipld::Integer(header.kind.into())),
        (
            "root".to_owned(),
            header.root.map_or(Ipld::Null, Ipld::Link),
        ),
        ("view".to_owned(), Ipld::Link(header.view)),
        ("count".to_owned(), Ipld::Integer(header.count.into())),
        (
            "parents".to_owned(),
            Ipld::List(header.parents.iter().copied().map(Ipld::Link).collect()),
        ),
        ("priority".to_owned(), Ipld::Integer(header.priority.into())),
    ])
}

fn library(map: BTreeMap<String, Ipld>) -> Vec<u8> {
    serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("the library encodes it")
}

fn refused(bytes: &[u8]) -> ViewBlockError {
    view_block_error(GroupHeader::accept(bytes).expect_err("refused"))
}

/// Why `bytes` cannot be read as a header at all; the receiver refuses them
/// too.
fn unreadable(bytes: &[u8]) -> ViewBlockError {
    assert!(GroupHeader::accept(bytes).is_err());
    view_block_error(GroupHeader::decode(bytes).expect_err("unreadable"))
}

/// Two parents whose binary order differs from their base32 string order.
fn two_parents() -> (Cid, Cid) {
    let (a, b) = (cid(1), cid(26));
    assert!(a.to_bytes() < b.to_bytes());
    assert!(a.to_string() > b.to_string());
    (a, b)
}

#[test]
fn round_trips_and_is_accepted() {
    let (a, b) = two_parents();
    let written = header(vec![a, b]);
    let bytes = written.encode().expect("encodes");
    assert_eq!(GroupHeader::decode(&bytes).expect("decodes"), written);
    assert_eq!(GroupHeader::accept(&bytes).expect("accepted"), written);
}

#[test]
fn writes_the_bytes_the_library_writes_for_canonical_values() {
    let (a, b) = two_parents();
    for written in [header(vec![]), header(vec![a]), header(vec![a, b])] {
        assert_eq!(written.encode().expect("encodes"), library(ipld(&written)));
    }
    let mut empty_tree = header(vec![a]);
    empty_tree.root = None;
    assert_eq!(
        empty_tree.encode().expect("encodes"),
        library(ipld(&empty_tree))
    );
    assert_eq!(
        GroupHeader::accept(&empty_tree.encode().expect("encodes"))
            .expect("accepted")
            .root,
        None
    );
}

#[test]
fn is_named_by_a_dag_cbor_sha256_cidv1() {
    let (bytes, cid) = header(vec![]).encode_with_cid().expect("encodes");
    assert_eq!(cid.version(), cid::Version::V1);
    assert_eq!(cid.codec(), DAG_CBOR_CODEC);
    assert_eq!(cid.hash().code(), SHA2_256_CODE);
    assert_eq!(
        cid,
        crate::block::generate_cid_from_bytes(&bytes).expect("cid")
    );
}

#[test]
fn the_parents_set_alone_decides_the_bytes() {
    let (a, b) = two_parents();
    let c = cid(50);
    let sorted = header(vec![a, c, b]).encode().expect("encodes");
    for parents in [vec![b, c, a], vec![c, a, b, a], vec![a, a, b, c, c, b]] {
        assert_eq!(header(parents).encode().expect("encodes"), sorted);
    }
}

#[test]
fn parents_sort_by_binary_bytes_not_strings() {
    let parents: Vec<Cid> = (0..=255u8).step_by(15).map(cid).collect();
    let sorted = crate::view_block::sort_parents(&parents);
    let bytes: Vec<Vec<u8>> = sorted.iter().map(Cid::to_bytes).collect();
    assert!(bytes.windows(2).all(|pair| pair[0] < pair[1]));
    let strings: Vec<String> = sorted.iter().map(Cid::to_string).collect();
    assert!(!strings.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn refuses_unsorted_parents() {
    let (a, b) = two_parents();
    let bytes = library(ipld(&header(vec![b, a])));
    assert!(matches!(refused(&bytes), ViewBlockError::ParentsUnsorted));
}

#[test]
fn refuses_a_parent_named_twice() {
    let (a, _) = two_parents();
    let bytes = library(ipld(&header(vec![a, a])));
    assert!(matches!(refused(&bytes), ViewBlockError::ParentsRepeated));
    assert!(GroupHeader::accept(&header(vec![a]).encode().expect("encodes")).is_ok());
}

#[test]
fn refuses_more_parents_than_a_header_may_name() {
    let parents = |count: usize| -> Vec<Cid> {
        (0..count)
            .map(|n| crate::block::generate_cid_from_bytes(&n.to_be_bytes()).expect("a CID"))
            .collect()
    };
    let limit = GroupHeader::MAX_PARENTS;
    let most = header(parents(limit)).encode().expect("encodes");
    assert!(GroupHeader::accept(&most).is_ok());
    let more = header(parents(limit + 1)).encode().expect("encodes");
    let error = refused(&more);
    assert!(matches!(error, ViewBlockError::TooManyParents { .. }));
    assert_eq!(
        error.to_string(),
        "group header names more than 1024 parents"
    );
}

#[test]
fn refuses_a_parent_no_header_has() {
    let digest = |code, bytes: &[u8]| cid::multihash::Multihash::<64>::wrap(code, bytes).unwrap();
    for parent in [
        Cid::new_v1(DAG_CBOR_CODEC, digest(0, b"short")),
        Cid::new_v1(DAG_CBOR_CODEC, digest(SHA2_256_CODE, &[7; 20])),
        Cid::new_v1(0x55, digest(SHA2_256_CODE, &[7; 32])),
    ] {
        let bytes = header(vec![parent]).encode().expect("encodes");
        assert!(matches!(
            refused(&bytes),
            ViewBlockError::ParentNotAHeader(named) if named == parent
        ));
    }
}

/// The fixture `ViewBlockEncoding.red_reordered_fields_decode` names: the
/// header's keys in reverse order, written by hand. The writer's bytes are
/// accepted, the reversed refused.
#[test]
fn refuses_fields_in_another_order() {
    let written = header(vec![cid(4)]);
    let mut reversed = Vec::new();
    cbor::map_head(&mut reversed, 7);
    cbor::text(&mut reversed, "priority");
    cbor::uint(&mut reversed, written.priority);
    cbor::text(&mut reversed, "parents");
    cbor::array_head(&mut reversed, 1);
    cbor::link(&mut reversed, &written.parents[0]).expect("a CIDv1");
    cbor::text(&mut reversed, "count");
    cbor::uint(&mut reversed, written.count);
    cbor::text(&mut reversed, "view");
    cbor::link(&mut reversed, &written.view).expect("a CIDv1");
    cbor::text(&mut reversed, "root");
    cbor::link(&mut reversed, &written.root.expect("a root")).expect("a CIDv1");
    cbor::text(&mut reversed, "kind");
    cbor::uint(&mut reversed, written.kind);
    cbor::text(&mut reversed, "key");
    cbor::bytes(&mut reversed, &written.key);
    assert_ne!(reversed, written.encode().expect("encodes"));
    assert!(GroupHeader::accept(&reversed).is_err());
    assert!(GroupHeader::accept(&written.encode().expect("encodes")).is_ok());
}

#[test]
fn refuses_an_integer_in_a_longer_form() {
    let written = header(vec![]);
    let canonical = written.encode().expect("encodes");
    let mut long = Vec::new();
    cbor::map_head(&mut long, 7);
    cbor::text(&mut long, "key");
    cbor::bytes(&mut long, &written.key);
    cbor::text(&mut long, "kind");
    let rest = &canonical[long.len() + 1..];
    long.put(&[UNSIGNED << 5 | 24, 0]);
    long.extend_from_slice(rest);
    assert!(GroupHeader::accept(&long).is_err());
}

/// The receiver takes what decoding and writing again gives back unchanged
/// with parents a header can have, and nothing else: every byte of a header changed to every value, and every
/// cut.
#[test]
fn takes_exactly_what_the_writer_writes() {
    let (a, b) = two_parents();
    let bytes = header(vec![a, b]).encode().expect("encodes");
    let rewritten = |bytes: &[u8]| {
        GroupHeader::decode(bytes).is_ok_and(|header| {
            let real = cid(4);
            let of_headers = header
                .parents
                .iter()
                .all(|parent| parent.to_bytes()[..4] == real.to_bytes()[..4]);
            of_headers && header.encode().is_ok_and(|written| written == bytes)
        })
    };
    for at in 0..bytes.len() {
        assert!(GroupHeader::accept(&bytes[..at]).is_err());
        let mut changed = bytes.clone();
        for value in 0..=u8::MAX {
            changed[at] = value;
            assert_eq!(
                GroupHeader::accept(&changed).is_ok(),
                rewritten(&changed),
                "byte {at} as {value:#04x}"
            );
        }
    }
}

#[test]
fn refuses_an_extra_field() {
    let written = header(vec![]);
    let mut map = ipld(&written);
    map.insert("extra".to_owned(), Ipld::Null);
    assert!(matches!(
        refused(&library(map)),
        ViewBlockError::NotCanonical
    ));
}

#[test]
fn refuses_a_missing_or_mistyped_field() {
    let written = header(vec![]);
    let mut missing = ipld(&written);
    missing.remove("count");
    assert!(matches!(
        unreadable(&library(missing)),
        ViewBlockError::Field { field: "count", .. }
    ));
    let mut negative = ipld(&written);
    negative.insert("priority".to_owned(), Ipld::Integer(-1));
    assert!(matches!(
        unreadable(&library(negative)),
        ViewBlockError::Field {
            field: "priority",
            ..
        }
    ));
    let mut text_key = ipld(&written);
    text_key.insert("key".to_owned(), Ipld::String("k".to_owned()));
    assert!(matches!(
        unreadable(&library(text_key)),
        ViewBlockError::Field { field: "key", .. }
    ));
}

#[test]
fn refuses_what_is_not_a_map_or_has_bytes_after_it() {
    assert!(matches!(
        unreadable(&library_value(Ipld::Integer(5))),
        ViewBlockError::NotAMap { .. }
    ));
    let mut trailing = header(vec![]).encode().expect("encodes");
    trailing.push(0);
    assert!(matches!(unreadable(&trailing), ViewBlockError::Decode(_)));
}

fn library_value(value: Ipld) -> Vec<u8> {
    serde_ipld_dagcbor::to_vec(&value).expect("the library encodes it")
}

#[test]
fn refuses_and_never_writes_a_cidv0() {
    let mut written = header(vec![cid_v0(3)]);
    assert!(matches!(
        view_block_error(written.encode().expect_err("refused")),
        ViewBlockError::CidNotV1(_)
    ));
    assert!(matches!(
        refused(&library(ipld(&written))),
        ViewBlockError::CidNotV1(_)
    ));
    written.parents.clear();
    written.view = cid_v0(1);
    assert!(matches!(
        refused(&library(ipld(&written))),
        ViewBlockError::CidNotV1(_)
    ));
}

#[test]
fn derives_its_grouping_id_from_kind_and_key() {
    let doc = [7; 16];
    let written = header(vec![]);
    assert_eq!(
        written.grouping_id().expect("a kind"),
        GroupKey::Source(doc).grouping_id()
    );
    for kind in [7, 260, u64::MAX] {
        let mut unknown = written.clone();
        unknown.kind = kind;
        assert!(matches!(
            view_block_error(unknown.grouping_id().expect_err("no kind")),
            ViewBlockError::UnknownKind(k) if k == kind
        ));
    }
    assert_eq!(GroupKind::from_tag(4).expect("a kind"), GroupKind::GroupBy);
}

#[test]
fn admits_only_a_header_that_fits_its_view() {
    let written = header(vec![]);
    let bytes = written.encode().expect("encodes");
    assert_eq!(
        GroupHeader::admit(&bytes, &GroupShape::Source).expect("admitted"),
        written
    );
    assert!(matches!(
        view_block_error(GroupHeader::admit(&bytes, &GroupShape::GroupBy).expect_err("refused")),
        ViewBlockError::WrongKind {
            kind: 0,
            expected: 4
        }
    ));
    let mut kind_260 = written.clone();
    kind_260.kind = 260;
    kind_260.key = vec![0; 32];
    let bytes = kind_260.encode().expect("encodes");
    assert!(GroupHeader::accept(&bytes).is_ok());
    assert!(matches!(
        view_block_error(GroupHeader::admit(&bytes, &GroupShape::GroupBy).expect_err("refused")),
        ViewBlockError::WrongKind { kind: 260, .. }
    ));
    let (a, b) = two_parents();
    let unsorted = library(ipld(&header(vec![b, a])));
    assert!(matches!(
        view_block_error(GroupHeader::admit(&unsorted, &GroupShape::Source).expect_err("refused")),
        ViewBlockError::ParentsUnsorted
    ));
}

#[test]
fn a_header_naming_more_outputs_than_indexes_is_refused() {
    let mut most = header(vec![]);
    most.count = GroupHeader::MAX_OUTPUTS;
    let bytes = most.encode().expect("encodes");
    assert!(GroupHeader::admit(&bytes, &GroupShape::Source).is_ok());
    most.count += 1;
    let bytes = most.encode().expect("encodes");
    assert!(matches!(
        view_block_error(GroupHeader::admit(&bytes, &GroupShape::Source).expect_err("refused")),
        ViewBlockError::TooManyOutputs {
            count: 4_294_967_296,
            limit: 4_294_967_295
        }
    ));
}
