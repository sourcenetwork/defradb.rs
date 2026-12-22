//! A value's identity: the BLAKE3 hash of its whole content and its length,
//! whatever cut the pieces took, and the CID it wears outside the node.

mod common;

use cid::Cid;
use common::{noise, prose, sizes, Stream};
use multihash::Multihash;
use pieces::{
    CutSpec, Error, PieceCutter, PieceList, PieceSizes, PieceWriter, ValueId, MAX_SIZE_CEILING,
};

#[test]
fn a_value_id_is_the_documented_blake3_digest_and_length() {
    // BLAKE3 of the empty input, and of "abc", the two published vectors.
    let empty = ValueId::of(&[]);
    assert_eq!(
        empty.hash(),
        &hex("af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262")
    );
    assert_eq!(empty.size(), 0);
    assert!(empty.is_empty());

    let abc = ValueId::of(b"abc");
    assert_eq!(
        abc.hash(),
        &hex("6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85")
    );
    assert_eq!(abc.size(), 3);
    assert!(!abc.is_empty());
}

#[test]
fn the_streamed_value_id_is_the_id_of_the_whole_bytes() {
    for bytes in [noise(300_000), prose(300_000)] {
        let whole = ValueId::of(&bytes);
        let mut stream = Stream::new(11);
        let mut at = 0;
        let mut writer =
            PieceWriter::with_sizes(sizes(), Vec::new()).expect("sizes this build cuts at");
        while at < bytes.len() {
            let step = 1 + (stream.next_u64() % 5_000) as usize;
            let end = (at + step).min(bytes.len());
            writer
                .write(&bytes[at..end])
                .expect("a sink that never fails");
            at = end;
            assert_eq!(writer.value_id().size(), at as u64);
        }
        let (id, _, _) = writer.finish().expect("a sink that never fails");
        assert_eq!(id, whole);
    }
}

#[test]
fn the_same_bytes_under_two_cuts_have_two_roots_and_one_value_id() {
    let bytes = noise(500_000);
    let coarse = PieceSizes::new(32 * 1024, 64 * 1024, 128 * 1024).expect("sizes in order");
    let fine = PieceSizes::new(4 * 1024, 8 * 1024, 32 * 1024).expect("sizes in order");

    let mut ids = Vec::new();
    let mut roots = Vec::new();
    for cut in [coarse, fine] {
        let pieces = PieceCutter::cut(&bytes, cut);
        let list = PieceList::from_pieces(CutSpec::fastcdc_v1(cut), &pieces)
            .expect("a cutter emits its pieces in order");
        ids.push(ValueId::of(&bytes));
        roots.push(list.root());
    }
    assert_eq!(
        ids[0], ids[1],
        "the value is the same value under both cuts"
    );
    assert_ne!(roots[0], roots[1], "each cut has its own list root");

    // And the writer reaches the same two roots and the one id.
    let mut streamed = Vec::new();
    for cut in [coarse, fine] {
        let mut writer =
            PieceWriter::with_sizes(cut, Vec::new()).expect("sizes this build cuts at");
        writer.write(&bytes).expect("a sink that never fails");
        streamed.push(writer.finish().expect("a sink that never fails"));
    }
    assert_eq!(streamed[0].0, streamed[1].0);
    assert_eq!(streamed[0].0, ids[0]);
    assert_ne!(streamed[0].1, streamed[1].1);
    assert_eq!(streamed[0].1, roots[0]);
    assert_eq!(streamed[1].1, roots[1]);
}

#[test]
fn a_value_id_wears_a_cid_and_reads_back_from_it() {
    for bytes in [Vec::new(), b"a value".to_vec(), noise(100_000)] {
        let id = ValueId::of(&bytes);
        let cid = id.to_cid();
        assert_eq!(cid.version(), cid::Version::V1);
        assert_eq!(cid.codec(), 0x55);
        assert_eq!(cid.hash().code(), 0x1e);
        assert_eq!(cid.hash().size(), 32);
        assert_eq!(ValueId::from_cid(&cid, id.size()), Ok(id));
        // The CID is text, and the text is the same CID back.
        let text: Cid = cid.to_string().parse().expect("a CID as text");
        assert_eq!(ValueId::from_cid(&text, id.size()), Ok(id));
    }
}

#[test]
fn a_cid_that_is_not_a_value_cid_is_refused() {
    let id = ValueId::of(b"a value");
    let cid = id.to_cid();
    let good: [u8; 32] = cid.hash().digest().try_into().expect("a 32-byte digest");

    // Another multihash: BLAKE3 is the only hash a value may wear.
    let sha = Multihash::<64>::wrap(0x12, &good).expect("a 32-byte digest is a multihash");
    let other_hash = Cid::new_v1(0x55, sha);
    assert!(matches!(
        ValueId::from_cid(&other_hash, 3),
        Err(Error::NotValueCid(_))
    ));

    // Another codec: the id is raw bytes, not a node or a dag.
    let dag_cbor = Cid::new_v1(0x71, *cid.hash());
    assert!(matches!(
        ValueId::from_cid(&dag_cbor, 3),
        Err(Error::NotValueCid(_))
    ));

    // A BLAKE3 digest of another width is not a value's 32 bytes.
    let short = Multihash::<64>::wrap(0x1e, &good[..16]).expect("a 16-byte digest is a multihash");
    let short_cid = Cid::new_v1(0x55, short);
    assert!(matches!(
        ValueId::from_cid(&short_cid, 3),
        Err(Error::NotValueCid(_))
    ));
    assert_eq!(
        ValueId::from_cid(&short_cid, 3),
        Err(Error::NotValueCid(short_cid.to_string()))
    );
}

#[test]
fn the_cut_of_a_value_does_not_change_its_id() {
    // Every piece size the crate allows, over one value: one id, many roots.
    let bytes = noise(120_000);
    let expected = ValueId::of(&bytes);
    let mut roots = std::collections::BTreeSet::new();
    for (avg, max) in [
        (8 * 1024, 16 * 1024),
        (8 * 1024, 64 * 1024),
        (16 * 1024, MAX_SIZE_CEILING),
    ] {
        let cut = PieceSizes::new(4 * 1024, avg, max).expect("sizes in order");
        let mut writer =
            PieceWriter::with_sizes(cut, Vec::new()).expect("sizes this build cuts at");
        writer.write(&bytes).expect("a sink that never fails");
        let (id, root, list) = writer.finish().expect("a sink that never fails");
        assert_eq!(id, expected);
        assert_eq!(list.total_len(), bytes.len() as u64);
        assert_eq!(list.root(), root);
        roots.insert(root);
    }
    assert!(roots.len() > 1, "different cuts, different roots");
}

#[test]
fn the_id_of_an_open_stream_is_the_id_of_what_it_was_fed_so_far() {
    let bytes = noise(10_000);
    let mut writer =
        PieceWriter::with_sizes(sizes(), Vec::new()).expect("sizes this build cuts at");
    writer.write(&bytes).expect("a sink that never fails");
    assert_eq!(writer.value_id(), ValueId::of(&bytes));

    let mut empty = PieceWriter::with_sizes(sizes(), Vec::new()).expect("sizes this build cuts at");
    empty.write(&[]).expect("a sink that never fails");
    assert_eq!(empty.value_id(), ValueId::of(&[]));
    let (id, root, list) = empty.finish().expect("a sink that never fails");
    assert_eq!(id, ValueId::of(&[]));
    assert_eq!(
        root,
        PieceList::with_spec(CutSpec::fastcdc_v1(sizes())).root(),
        "an empty stream has no piece"
    );
    assert!(list.is_empty());
}

fn hex(text: &str) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    for (at, pair) in text.as_bytes().chunks(2).enumerate() {
        let pair = std::str::from_utf8(pair).expect("hex is ASCII");
        bytes[at] = u8::from_str_radix(pair, 16).expect("hex is hex");
    }
    bytes
}
