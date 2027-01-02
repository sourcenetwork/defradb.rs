//! The key classes against the house rules' reads and writes, one family at
//! a time: the class each key gets, then what that class does to commits
//! through the adapter.

use std::str::FromStr;

use regolith::{KeyClass, KeyClassifier};

use super::DefraKeyClassifier;
use crate::corekv::{Error, Key, Store};
use crate::keys::DocIDBitmapKey;
use crate::keys::{HeadstoreColPublishedKey, HeadstoreColSetKey, HeadstoreDocSetKey};
use crate::stores::piece_keys::{list_key, piece_key, piece_part_key};
use crate::{RegolithStore, RegolithStoreOptions};

const CID: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";

/// A CIDv1 of raw bytes sealed by BLAKE3's 32-byte digest: the codec `0x55`,
/// the multihash code `0x1e` and the digest's length `0x20`, as a piece's CID
/// is built.
fn blake3_raw_cid() -> Vec<u8> {
    let mut bytes = vec![0x01, 0x55, 0x1e, 0x20];
    bytes.extend((0u8..32).map(|byte| byte.wrapping_mul(7).wrapping_add(1)));
    bytes
}

fn class(key: &[u8]) -> KeyClass {
    DefraKeyClassifier.classify(key)
}

/// A key of the headstore as the store writes it, behind the namespace byte.
fn headstore(key: &[u8]) -> Vec<u8> {
    [b"h".as_slice(), key].concat()
}

/// A head set is one ordinary key, whatever the width of the document's short
/// ID: a merge into it is blind and a read of it names no parts.
#[test]
fn head_set_keys_are_ordinary() {
    let cid = cid::Cid::from_str(CID).unwrap();
    for id in [1u64, 47, 239, 240, 287, 2287, 2288, u64::MAX] {
        assert_eq!(
            class(&headstore(&HeadstoreDocSetKey::new(id).bytes())),
            KeyClass::Ordinary
        );
    }
    for id in [0u32, 7, 42, u32::MAX] {
        assert_eq!(
            class(&headstore(&HeadstoreColSetKey::new(id).bytes())),
            KeyClass::Ordinary
        );
        assert_eq!(
            class(&headstore(&HeadstoreColPublishedKey::new(id, cid).bytes())),
            KeyClass::Ordinary
        );
    }
}

/// A collection's DocID bitmap is one ordinary key, read without parts.
#[test]
fn docid_bitmap_keys_are_ordinary() {
    for id in [0u32, 1, 239, 240, 2288, u32::MAX] {
        assert_eq!(
            class(&[b"d".as_slice(), &DocIDBitmapKey::new(id).bytes()].concat()),
            KeyClass::Ordinary
        );
    }
}

/// A key of the old head layout is not in any family: it stays ordinary,
/// like any key a family does not recognise.
#[test]
fn keys_of_the_old_head_layout_stay_ordinary() {
    for key in [
        b"h/d/\x01/field/cid".as_slice(),
        b"h/ds/\x01/field/parent/child",
        b"h/c/1/cid",
        b"h/cs/1/parent/child",
        b"h/d",
        b"h/different/",
    ] {
        assert_eq!(class(key), KeyClass::Ordinary, "{key:?}");
    }
}

/// Blocks are content addressed, the arrival journal is a log, and every
/// decision key is ordinary: one winner by design, or a blind write.
#[test]
fn every_other_family_has_its_declared_class() {
    assert_eq!(class(b"b\x01\x55\x00\x03abc"), KeyClass::ContentAddressed);
    for key in [
        b"s/arrival/7/head".as_slice(),
        b"s/arrival/7/row/00000000000000000001",
        b"s/arrival/7/doc/bae-1",
        b"d/vplog/7/3/0/head",
        b"d/vplog/7/3/0/row/00000000000000000001",
        b"/vplog/7/3/0/head",
        b"d/iplog/7/3/head",
        b"d/iplog/7/3/row/00000000000000000001",
        b"/iplog/7/3/head",
        b"d/sqlog/7/3/head",
        b"d/sqlog/7/3/row/00000000000000000001",
        b"/sqlog/7/3/head",
    ] {
        assert_eq!(class(key), KeyClass::Log, "{key:?}");
    }
    for key in [
        b"".as_slice(),
        b"b",
        b"b\x01invalid",
        b"bm\x01\x55\x00\x03abc",
        b"s/arrival",
        b"d/vplog",
        b"d/iplog",
        b"d/iprec/7/3/\x00\x00\x00\x00\x00\x00\x00\x01",
        b"d/sqlog",
        b"d/sqroot/7/3",
        b"d/sqm/7/3/\x00\x00\x00\x00\x00\x00\x00\x01",
        b"d/sqfill/7/3",
        b"s/sq/reg/7",
        b"h/p/\x01/0000000000000001/cid",
        b"h/p/applied",
        b"h/r/\x01/field/cid",
        b"h/f/users/email/cid",
        b"h/g/users/cid",
        b"d/d/collection/\x01",
        b"d/del/collection/\x01",
        b"d/v/collection/\x01",
        b"d/\x01/\x02/value",
        b"h/vh/\x07/\x03/////////////////////////////////",
        b"h/vh/\x07",
        b"h/vn/\x07/\x03",
        b"d/vi/\x07/\x03//////////////////////////////////\x00",
        b"d/vi/\x07/\x03//////////////////////////////////\xfb\xff\xff\xff\xff",
        b"s/d/p/doc",
        b"s/seq/doc",
        b"a/zanzibar/7/rel/users/bae-1/owner/subject",
        b"a/zanzibar/counter",
        b"e\x01\x55\x00\x03abc",
        b"unknown",
    ] {
        assert_eq!(class(key), KeyClass::Ordinary, "{key:?}");
    }
}

/// A piece's key names its bytes, and so does a part of a big piece: the CID of
/// the piece and the four bytes of the part's index. A key short of its CID or
/// of its index, or with bytes where the index is not, stays ordinary.
#[test]
fn pieces_and_their_parts_are_content_addressed() {
    let cid = blake3_raw_cid();
    assert_eq!(class(&piece_key(&cid)), KeyClass::ContentAddressed);
    for index in [0u32, 1, u32::MAX] {
        assert_eq!(
            class(&piece_part_key(&cid, index)),
            KeyClass::ContentAddressed,
            "{index}"
        );
    }
    for key in [
        b"f".as_slice(),
        b"f\x01",
        b"f\x01\x55",
        b"f\x01\x55\x1e",
        b"fp",
        b"fp\x01",
        b"fp\x01\x55",
        b"fp\x01\x55\x1e",
        b"fp\x01\x55\x00\x03ab",
    ] {
        assert_eq!(class(key), KeyClass::Ordinary, "{key:?}");
    }
    let truncated = &cid[..cid.len() - 1];
    assert_eq!(class(&piece_key(truncated)), KeyClass::Ordinary);
    // A CID key names its bytes and nothing after them: a block, a piece or a
    // prolly node whose key carries more is not one of those.
    let piece = piece_key(&cid);
    let trailing = [piece.as_slice(), b"\x00"].concat();
    assert_eq!(class(&trailing), KeyClass::Ordinary);
    assert_eq!(
        class(&[b"b".as_slice(), &cid[..], b"\x00"].concat()),
        KeyClass::Ordinary
    );
    assert_eq!(
        class(&[b"t".as_slice(), &cid[..], b"\x00"].concat()),
        KeyClass::Ordinary
    );
    // A part's key is its piece's CID and four bytes of index, no fewer and no
    // more.
    let part = piece_part_key(&cid, 1);
    assert_eq!(class(&part[..part.len() - 1]), KeyClass::Ordinary);
    assert_eq!(
        class(&[part.as_slice(), b"\x00"].concat()),
        KeyClass::Ordinary
    );
}

/// A piece list's key names its bytes, and no other shape is a list key.
#[test]
fn a_piece_list_key_is_content_addressed() {
    let cid = blake3_raw_cid();
    assert_eq!(class(&list_key(&cid)), KeyClass::ContentAddressed);
    for key in [
        b"l".as_slice(),
        b"l\x01",
        b"l\x01\x55",
        b"l\x01\x55\x1e",
        b"l\x01\x55\x00\x03ab",
    ] {
        assert_eq!(class(key), KeyClass::Ordinary, "{key:?}");
    }
    let list = list_key(&cid);
    assert_eq!(class(&list[..list.len() - 1]), KeyClass::Ordinary);
    assert_eq!(
        class(&[list.as_slice(), b"\x00"].concat()),
        KeyClass::Ordinary
    );
}

/// Two writers of one head set each read it without naming parts and merge
/// into it: both commit, and neither read is validated.
#[test]
fn one_head_set_commutes() {
    workers::block_on(async {
        for key in [
            HeadstoreDocSetKey::new(1).bytes(),
            HeadstoreColSetKey::new(1).bytes(),
        ] {
            let key = headstore(&key);
            let store = RegolithStore::in_memory().unwrap();
            let operand = |name: &[u8]| {
                let mut write = crate::merge::head_set::Write::default();
                write.add(name, 1);
                write.operand()
            };
            let mut seed = store.new_txn(false).await.unwrap();
            seed.merge(&key, &operand(b"a")).await.unwrap();
            seed.commit().await.unwrap();
            let mut first = store.new_txn(false).await.unwrap();
            let mut second = store.new_txn(false).await.unwrap();
            for (txn, name) in [(&mut first, b"b"), (&mut second, b"c")] {
                assert!(txn.get_parts(&key, &[]).await.unwrap().is_some());
                txn.merge(&key, &operand(name)).await.unwrap();
            }
            first.commit().await.unwrap();
            second.commit().await.unwrap();
            let read = store.new_txn(true).await.unwrap();
            let set =
                crate::merge::head_set::Set::read(&read.get(&key).await.unwrap().unwrap()).unwrap();
            assert_eq!(set.live().count(), 3, "{key:?}");
        }
    })
    .unwrap()
}

async fn same_block_writes(options: RegolithStoreOptions) {
    let dir = tempfile::tempdir().unwrap();
    let store = RegolithStore::open_with_options(dir.path(), options).unwrap();
    let mut first = store.new_txn(false).await.unwrap();
    let mut second = store.new_txn(false).await.unwrap();
    for txn in [&mut first, &mut second] {
        assert!(txn.get(b"b\x01\x55\x00\x03abc").await.unwrap().is_none());
        txn.set(b"b\x01\x55\x00\x03abc", b"same block")
            .await
            .unwrap();
    }
    first.commit().await.unwrap();
    second.commit().await.unwrap();
}

/// Two creates of one block both commit, sealed at rest or not.
#[test]
fn identical_blocks_commit_with_engine_encryption() {
    workers::block_on(async {
        same_block_writes(RegolithStoreOptions::default().with_encryption_key([42; 32])).await;
        same_block_writes(RegolithStoreOptions::memory()).await;
    })
    .unwrap()
}

/// Decision keys have one winner.
#[test]
fn ordinary_decision_keys_have_one_winner() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        for key in [
            b"bm\x01\x55\x00\x03abc".as_slice(),
            b"h/p/applied",
            b"h/r/\x01/field/cid",
            b"h/rc/1/cid",
            b"h/vh/\x07/\x03/////////////////////////////////",
            b"h/vn/\x07/\x03",
            b"d/vi/\x07/\x03//////////////////////////////////\x00",
            b"s/d/p/doc",
            b"a/zanzibar/owner",
            b"d/del/doc",
        ] {
            let mut first = store.new_txn(false).await.unwrap();
            let mut second = store.new_txn(false).await.unwrap();
            for txn in [&mut first, &mut second] {
                assert!(txn.get(key).await.unwrap().is_none());
                txn.set(key, b"present").await.unwrap();
            }
            first.commit().await.unwrap();
            assert!(
                matches!(second.commit().await, Err(Error::TxnConflictDetails(_))),
                "{key:?}"
            );
        }
    })
    .unwrap()
}

/// A block's key names its bytes: two different values under one key are
/// refused, not merged.
#[test]
fn concurrent_different_block_bytes_are_rejected() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let mut first = store.new_txn(false).await.unwrap();
        let mut second = store.new_txn(false).await.unwrap();
        first.set(b"b\x01\x55\x00\x03abc", b"first").await.unwrap();
        second
            .set(b"b\x01\x55\x00\x03abc", b"second")
            .await
            .unwrap();
        first.commit().await.unwrap();
        assert!(matches!(second.commit().await, Err(Error::Backend(_))));
        let read = store.new_txn(true).await.unwrap();
        assert_eq!(
            read.get(b"b\x01\x55\x00\x03abc").await.unwrap().as_deref(),
            Some(b"first".as_slice())
        );
    })
    .unwrap()
}

/// A decision taken on a block being present conflicts with its deletion.
#[test]
fn deleting_a_block_invalidates_a_presence_decision() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let mut seed = store.new_txn(false).await.unwrap();
        seed.set(b"b\x01\x55\x00\x03abc", b"block").await.unwrap();
        seed.commit().await.unwrap();
        let mut reader = store.new_txn(false).await.unwrap();
        assert!(reader.get(b"b\x01\x55\x00\x03abc").await.unwrap().is_some());
        reader.set(b"decision", b"block exists").await.unwrap();
        let mut delete = store.new_txn(false).await.unwrap();
        delete.delete(b"b\x01\x55\x00\x03abc").await.unwrap();
        delete.commit().await.unwrap();
        assert!(matches!(
            reader.commit().await,
            Err(Error::TxnConflictDetails(_))
        ));
    })
    .unwrap()
}
