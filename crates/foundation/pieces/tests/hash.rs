//! A piece's hash and the CID it wears: BLAKE3 of its own bytes, worn as a
//! CIDv1/raw, and refused when a peer names anything else.

use cid::Cid;
use multihash::Multihash;
use pieces::{Error, ListRoot, PieceHash};

#[test]
fn a_hash_is_the_documented_blake3_digest() {
    // BLAKE3 of the empty input, which every implementation agrees on.
    assert_eq!(
        PieceHash::of(&[]).to_string(),
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
    // …and of "abc", the other published vector.
    assert_eq!(
        PieceHash::of(b"abc").to_string(),
        "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
    );
}

#[test]
fn the_same_bytes_hash_the_same_and_other_bytes_do_not() {
    let bytes = b"a piece of a value";
    assert_eq!(PieceHash::of(bytes), PieceHash::of(bytes));
    assert_ne!(PieceHash::of(bytes), PieceHash::of(b"a piece of a value."));
    assert_ne!(PieceHash::of(b""), PieceHash::of(b"\0"));
}

#[test]
fn a_hash_is_thirty_two_bytes_and_round_trips_them() {
    let hash = PieceHash::of(b"round trip");
    let bytes = hash.as_bytes();
    assert_eq!(bytes.len(), 32);
    assert_eq!(PieceHash::from_slice(bytes), Ok(hash));
    assert_eq!(hash.to_string().len(), 64);
    assert_eq!(format!("{hash:?}"), format!("PieceHash({hash})"));
}

#[test]
fn a_hash_of_the_wrong_width_is_refused() {
    for len in [0, 1, 31, 33, 64] {
        let bytes = vec![0u8; len];
        assert_eq!(
            PieceHash::from_slice(&bytes),
            Err(Error::BadHashLength(len))
        );
    }
}

#[test]
fn a_hash_wears_a_cidv1_raw_blake3() {
    let hash = PieceHash::of(b"a piece");
    let cid = hash.to_cid();
    assert_eq!(cid.version(), cid::Version::V1);
    // 0x55 raw, 0x1e BLAKE3-256: the two codes a piece CID is made of.
    assert_eq!(cid.codec(), 0x55);
    assert_eq!(cid.hash().code(), 0x1e);
    assert_eq!(cid.hash().digest(), hash.as_bytes());
}

#[test]
fn a_piece_cid_addresses_its_hash_again() {
    for bytes in [b"".as_slice(), b"x", b"a whole piece of a value"] {
        let hash = PieceHash::of(bytes);
        assert_eq!(PieceHash::from_cid(&hash.to_cid()), Ok(hash));
    }
}

#[test]
fn a_cid_of_another_codec_or_hash_is_refused() {
    let digest = Multihash::wrap(0x1e, PieceHash::of(b"a piece").as_bytes())
        .expect("a 32-byte digest is a multihash");
    // Raw was 0x55; dag-pb is 0x70 and dag-cbor 0x71.
    for codec in [0x70u64, 0x71, 0x00] {
        let cid = Cid::new_v1(codec, digest);
        assert_eq!(
            PieceHash::from_cid(&cid),
            Err(Error::NotPieceCid(cid.to_string()))
        );
    }

    // The right codec, another hash function: sha2-256 is 0x12.
    let sha = Multihash::wrap(0x12, &[0u8; 32]).expect("a 32-byte digest is a multihash");
    let cid = Cid::new_v1(0x55, sha);
    assert_eq!(
        PieceHash::from_cid(&cid),
        Err(Error::NotPieceCid(cid.to_string()))
    );
}

#[test]
fn a_piece_cid_of_another_digest_width_is_refused() {
    // BLAKE3-256 over the wrong number of bytes: the code says 0x1e, the digest
    // is not 32 bytes, so it addresses no piece this crate holds.
    let short = Multihash::wrap(0x1e, &[0u8; 16]).expect("a 16-byte digest is a multihash");
    let cid = Cid::new_v1(0x55, short);
    assert_eq!(
        PieceHash::from_cid(&cid),
        Err(Error::NotPieceCid(cid.to_string()))
    );
}

#[test]
fn a_cid_survives_a_text_round_trip() {
    let cid = PieceHash::of(b"a piece to send to a peer").to_cid();
    let text = cid.to_string();
    let parsed: Cid = text.parse().expect("a CID is its own text form");
    assert_eq!(parsed, cid);
    assert_eq!(
        PieceHash::from_cid(&parsed),
        Ok(PieceHash::of(b"a piece to send to a peer"))
    );
}

#[test]
fn a_list_root_cid_addresses_its_root_again() {
    for bytes in [b"".as_slice(), b"x", b"a list of pieces"] {
        let root = ListRoot::of(bytes);
        let cid = root.to_cid();
        assert_eq!(cid.codec(), 0x71);
        assert_eq!(cid.hash().code(), 0x1e);
        assert_eq!(ListRoot::from_cid(&cid), Ok(root));
    }
}

#[test]
fn a_piece_cid_names_no_list_root() {
    let piece = PieceHash::of(b"a piece").to_cid();
    assert_eq!(
        ListRoot::from_cid(&piece),
        Err(Error::NotListCid(piece.to_string()))
    );
    let digest = Multihash::wrap(0x1e, PieceHash::of(b"a piece").as_bytes())
        .expect("a 32-byte digest is a multihash");
    for codec in [0x55u64, 0x70, 0x00] {
        let cid = Cid::new_v1(codec, digest);
        assert_eq!(
            ListRoot::from_cid(&cid),
            Err(Error::NotListCid(cid.to_string()))
        );
    }
    let sha = Multihash::wrap(0x12, &[0u8; 32]).expect("a 32-byte digest is a multihash");
    let cid = Cid::new_v1(0x71, sha);
    assert_eq!(
        ListRoot::from_cid(&cid),
        Err(Error::NotListCid(cid.to_string()))
    );
}

#[test]
fn hashes_order_by_their_bytes() {
    // A hash sorts by its bytes, so a list of them sorts the way a reader walks
    // it: this is what `PieceHash: Ord` is for.
    let mut hashes = [
        PieceHash::of(b"c"),
        PieceHash::of(b"a"),
        PieceHash::of(b"b"),
    ];
    hashes.sort();
    let from_zero = hashes
        .windows(2)
        .all(|pair| pair[0].as_bytes() <= pair[1].as_bytes());
    assert!(from_zero);
}
