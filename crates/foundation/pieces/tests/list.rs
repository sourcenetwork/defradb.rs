//! The flat piece list: its bytes, the cut it records, its root, and every refusal on read.

mod common;

use common::{cut, noise, sizes};
use pieces::{
    CutSpec, Error, ListRoot, PieceCutter, PieceHash, PieceList, PieceSizes, GEAR_FASTCDC_2020,
    LIST_CODEC, VERSION,
};

/// A list of `lens.len()` pieces whose hashes are distinct, so a swapped pair
/// of lengths cannot hide behind equal hashes.
fn list_of(lens: &[u32]) -> PieceList {
    let mut list = PieceList::empty();
    for (n, &len) in lens.iter().enumerate() {
        let hash = PieceHash::of(&(n as u64).to_le_bytes());
        list.push(hash, len).expect("a length a piece may be");
    }
    list
}

/// A list of the pieces `PieceCutter::cut` makes of `bytes`.
fn list_of_value(bytes: &[u8], sizes: PieceSizes) -> PieceList {
    PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut(bytes, sizes))
        .expect("a cutter emits its pieces in order")
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn an_empty_list_is_a_map_of_one_spec_and_no_entry() {
    let list = PieceList::empty();
    assert!(list.is_empty());
    assert_eq!(list.len(), 0);
    assert_eq!(list.total_len(), 0);
    assert_eq!(list.spec(), &CutSpec::default());
    // Five keys and no entry: 75 bytes.
    assert_eq!(list.encode().len(), 75);
    assert_eq!(PieceList::default(), list);
    assert_eq!(PieceList::decode(&list.encode()), Ok(list.clone()));
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn a_list_of_one_piece_is_the_spec_and_one_hash_and_length() {
    let hash = PieceHash::of(b"hello");
    let mut list = PieceList::empty();
    list.push(hash, 5).expect("a length a piece may be");
    let bytes = list.encode();
    // An empty list's 75 bytes, and an entry of 36 to 40: the array's one
    // header byte, the hash's two-byte string header and its 32 bytes, so 35,
    // then the length's own head and bytes. A 5-byte piece spends one byte on
    // it, so the entry is 36 and this list is 111.
    assert_eq!(list.encode().len(), 75 + 36);
    assert_eq!(bytes.len(), 111);
    assert_eq!(PieceList::decode(&bytes), Ok(list.clone()));

    // The one entry's length, right after its hash.
    let at = bytes
        .windows(32)
        .position(|window| window == hash.as_bytes())
        .expect("the hash of the one piece");
    assert_eq!(&bytes[at + 32..at + 33], &[0x05]);

    // Every further entry spends what its length costs, and nothing else.
    list.push(hash, 5).expect("a length a piece may be");
    assert_eq!(list.encode().len(), 111 + 36);

    // A length past 65535 takes its widest form, a head plus four bytes, so an
    // entry there is 40: the sizes a node ships with are mostly past that, so
    // 40 is the entry there.
    let mut at_defaults = PieceList::empty();
    at_defaults
        .push(PieceHash::of(b"one"), 64 * 1024)
        .expect("a length a piece may be");
    assert_eq!(at_defaults.encode().len(), 75 + 40);
    at_defaults
        .push(PieceHash::of(b"two"), 64 * 1024)
        .expect("a length a piece may be");
    assert_eq!(at_defaults.encode().len(), 75 + 2 * 40);
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn an_entry_is_36_37_38_or_40_bytes_by_how_long_the_piece_is() {
    // An entry is the array's one head, the hash's two-byte string head and its
    // 32 bytes — 35 — and then the length's own head and bytes. The length takes
    // one byte under 24, two under 256, three under 65536 and five above.
    for (len, entry) in [
        (1u32, 36usize),
        (23, 36),
        (24, 37),
        (255, 37),
        (256, 38),
        (65535, 38),
        (65536, 40),
    ] {
        let mut list = PieceList::empty();
        list.push(PieceHash::of(&len.to_le_bytes()), len)
            .expect("a length a piece may be");
        assert_eq!(
            list.encode().len(),
            75 + entry,
            "a piece of {len} bytes takes a {entry}-byte entry"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn a_list_is_the_dag_cbor_map_its_requirements_state() {
    // One 5-byte piece as a peer receives it, key for key.
    let hash = PieceHash::of(b"hello");
    let mut list = PieceList::empty();
    list.push(hash, 5).expect("a length a piece may be");
    let bytes = list.encode();

    let mut expected = Vec::new();
    expected.extend_from_slice(&[0xa5]); // map(5)
    expected.extend_from_slice(&[0x61, b'c', 0xa7]); // "c" -> map(7)
    expected.extend_from_slice(&[0x61, b'a', 0x1a, 0x00, 0x02, 0x00, 0x00]); // 131072
    expected.extend_from_slice(&[0x61, b'c', 0x67]); // "c" -> text(7)
    expected.extend_from_slice(b"fastcdc");
    expected.extend_from_slice(&[0x61, b'g', 0x6c]);
    expected.extend_from_slice(b"fastcdc-2020");
    expected.extend_from_slice(&[0x61, b'i', 0x1a, 0x00, 0x01, 0x00, 0x00]); // 65536
    expected.extend_from_slice(&[0x61, b'n', 0x01]); // normalization 1
    expected.extend_from_slice(&[0x61, b'v', 0x01]); // cutter version 1
    expected.extend_from_slice(&[0x61, b'x', 0x1a, 0x00, 0x08, 0x00, 0x00]); // 524288
    expected.extend_from_slice(&[0x61, b'e', 0x81, 0x82, 0x58, 0x20]); // "e" -> [ [
    expected.extend_from_slice(hash.as_bytes());
    expected.extend_from_slice(&[0x05]); // len 5
    expected.extend_from_slice(&[0x61, b'h', 0x66]); // "h"
    expected.extend_from_slice(b"blake3");
    expected.extend_from_slice(&[0x61, b'k', 0x18, 0x55]); // "k" 85
    expected.extend_from_slice(&[0x61, b'v', 0x01]); // layout version 1

    assert_eq!(bytes, expected);
    assert_eq!(bytes.len(), 111);
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn a_list_reads_back_as_the_list_it_was_written_from() {
    for lens in [
        &[1u32][..],
        &[4 * 1024][..],
        &[4 * 1024, 1][..],
        &[10, 300, 4 * 1024 * 1024][..],
    ] {
        let list = list_of(lens);
        let read = PieceList::decode(&list.encode()).expect("a list this code wrote");
        assert_eq!(read, list);
        assert_eq!(read.len(), lens.len());
    }
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn a_list_of_a_cut_value_reads_back_as_the_value_it_covers() {
    let bytes = noise(200_000);
    let list = list_of_value(&bytes, sizes());
    let read = PieceList::decode(&list.encode()).expect("a list this code wrote");
    assert_eq!(read, list);
    assert_eq!(read.total_len(), bytes.len() as u64);
    assert_eq!(read.entries(), list.entries());
    // The lengths the list holds are the lengths the cutter cut.
    let lengths: Vec<u32> = read.entries().iter().map(|entry| entry.len()).collect();
    assert_eq!(lengths, common::lengths(&cut(&bytes, sizes())));
}

#[test]
#[mantra_macros::req_test("defra.piece.list")]
fn the_root_is_the_hash_of_the_lists_own_bytes() {
    let empty = PieceList::empty();
    assert_eq!(empty.root(), ListRoot::of(&empty.encode()));

    let list = list_of_value(&noise(120_000), sizes());
    assert_eq!(list.root(), ListRoot::of(&list.encode()));
    // A root is a root of bytes, not of a list value: the same bytes are the
    // same root however they are held, and other bytes are another root.
    let other = PieceList::decode(&list.encode()).expect("a list this code wrote");
    assert_eq!(other.root(), ListRoot::of(&list.encode()));
    assert_ne!(list.root(), ListRoot::of(&list.encode()[..1]));
    assert_ne!(list.root(), empty.root());
}

#[test]
#[mantra_macros::req_test("defra.piece.list")]
fn the_root_wears_the_dag_cbor_codec_and_a_piece_the_raw_one() {
    let list = list_of_value(&noise(120_000), sizes());
    let root = list.root_cid();
    assert_eq!(root.version(), cid::Version::V1);
    // A list's bytes are DAG-CBOR, so the root that names them is 0x71.
    assert_eq!(root.codec(), LIST_CODEC);
    assert_eq!(root.codec(), 0x71);
    assert_eq!(root.hash().code(), 0x1e);
    assert_eq!(root.hash().digest(), list.root().as_bytes());

    // A piece holds only its own bytes: raw, 0x55.
    let piece = list.entries()[0].hash().to_cid();
    assert_eq!(piece.codec(), 0x55);
    assert_ne!(piece, root);
    // The same 32 bytes read as a piece address something else entirely, so a
    // root and a piece can never be confused for one another.
    let as_a_piece = PieceHash::from_slice(list.root().as_bytes()).expect("a root is 32 bytes");
    assert_ne!(
        list.root_cid(),
        as_a_piece.to_cid(),
        "the root is not a piece"
    );
}

#[test]
#[mantra_macros::req_test("defra.piece.list")]
fn a_list_that_reads_back_keeps_the_root_the_value_was_released_at() {
    let list = list_of_value(&noise(120_000), sizes());
    let read = PieceList::decode(&list.encode()).expect("a list this code wrote");
    assert_eq!(read.root(), list.root());
}

#[test]
#[mantra_macros::req_test("defra.piece.list")]
fn the_root_is_the_same_however_the_list_was_built() {
    let pieces = cut(&noise(120_000), sizes());
    let from_pieces =
        PieceList::from_pieces(CutSpec::fastcdc_v1(sizes()), &pieces).expect("pieces in order");

    let mut pushed = PieceList::with_spec(CutSpec::fastcdc_v1(sizes()));
    for piece in &pieces {
        pushed
            .push(piece.hash(), piece.len())
            .expect("a piece length");
    }

    assert_eq!(pushed, from_pieces);
    assert_eq!(pushed.root(), from_pieces.root());
}

#[test]
#[mantra_macros::req_test("defra.piece.list")]
fn two_different_split_of_the_same_bytes_have_two_roots() {
    let hash = PieceHash::of(b"a piece");
    let mut one_way = PieceList::empty();
    one_way.push(hash, 10).expect("a piece length");
    let mut other_way = PieceList::empty();
    other_way.push(hash, 5).expect("a piece length");
    other_way.push(hash, 5).expect("a piece length");

    assert_eq!(one_way.total_len(), other_way.total_len());
    assert_ne!(one_way.root(), other_way.root());
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn two_cuts_of_the_same_bytes_have_two_roots() {
    // The root commits to the cut, so two cuts of one value have two roots.
    let pieces = cut(&noise(120_000), sizes());
    let fine = PieceSizes::new(4 * 1024, 8 * 1024, 32 * 1024).expect("the floor, in order");
    let coarse = PieceSizes::new(8 * 1024, 16 * 1024, 64 * 1024).expect("the floor, in order");

    let one = PieceList::from_pieces(CutSpec::fastcdc_v1(fine), &pieces).expect("pieces in order");
    let other =
        PieceList::from_pieces(CutSpec::fastcdc_v1(coarse), &pieces).expect("pieces in order");

    assert_eq!(one.entries(), other.entries());
    assert_ne!(one.spec(), other.spec());
    assert_ne!(one.root(), other.root());
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn a_list_of_another_version_is_refused() {
    // The layout version lives in the map's "v" key.
    let bytes = list_of(&[10]).encode();
    let at = bytes
        .windows(3)
        .rposition(|window| window == [0x61, b'v', VERSION])
        .expect("the version key");
    for version in [0u8, 2] {
        let mut other = bytes.clone();
        other[at + 2] = version;
        assert_eq!(
            PieceList::decode(&other),
            Err(Error::UnknownVersion(version))
        );
    }

    // The old layout began with a bare version byte, not a map.
    assert!(matches!(
        PieceList::decode(&[VERSION, 0]),
        Err(Error::Cbor(_))
    ));
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn a_list_is_refused_unless_its_bytes_are_the_canonical_encoding() {
    let canonical = list_of(&[10, 300]).encode();
    assert_eq!(PieceList::decode(&canonical), Ok(list_of(&[10, 300])));

    // The average in a longer integer than it needs: two byte strings, two roots.
    let at = canonical
        .windows(5)
        .position(|window| window == [0x1a, 0x00, 0x02, 0x00, 0x00])
        .expect("the average size");
    let mut padded = canonical.clone();
    padded.splice(at..at + 5, [0x1b, 0, 0, 0, 0, 0x00, 0x02, 0x00, 0x00]);
    assert!(
        matches!(
            PieceList::decode(&padded),
            Err(Error::NotCanonical) | Err(Error::Cbor(_))
        ),
        "a longer integer for the same value"
    );

    // Two keys out of DAG-CBOR's order.
    let hash_pair = [0x61, b'h', 0x66, b'b', b'l', b'a', b'k', b'e', b'3'];
    let codec_pair = [0x61, b'k', 0x18, 0x55];
    let hash_at = canonical
        .windows(hash_pair.len())
        .position(|window| window == hash_pair)
        .expect("the hash pair");
    let codec_at = canonical
        .windows(codec_pair.len())
        .position(|window| window == codec_pair)
        .expect("the codec pair");
    let (first, first_pair, second, second_pair) = if hash_at < codec_at {
        (hash_at, hash_pair.to_vec(), codec_at, codec_pair.to_vec())
    } else {
        (codec_at, codec_pair.to_vec(), hash_at, hash_pair.to_vec())
    };
    let between = canonical[first + first_pair.len()..second].to_vec();
    let mut swapped = canonical.clone();
    swapped.splice(
        first..second + second_pair.len(),
        [second_pair, between, first_pair].concat(),
    );
    // DAG-CBOR's decoder refuses the order before our re-encode check sees it.
    assert!(
        matches!(
            PieceList::decode(&swapped),
            Err(Error::Cbor(_)) | Err(Error::NotCanonical)
        ),
        "a key out of order"
    );

    // Keys duplicated: the same pair spelled twice, in a map that says it holds
    // one more pair than the five a list has, so it is a duplicate and not a
    // byte past the map (`TrailingData`, covered just below).
    let mut twice = canonical.clone();
    assert_eq!(twice[0], 0xa5, "a list is a map of five pairs");
    twice[0] = 0xa6;
    twice.extend_from_slice(&[0x61, b'v', VERSION]);
    let duplicate = PieceList::decode(&twice).expect_err("a key spelled twice");
    // The duplicate is a key out of the map's strict order, not a byte past the
    // map: leaving the map's count at five fails with `TrailingData` instead, so
    // this pins the duplicate itself.
    assert_eq!(
        duplicate,
        Error::Cbor("UnorderedKey".to_string()),
        "the decoder's duplicate-key refusal, not a trailing byte"
    );

    // A byte past the last pair is not part of the map.
    let mut trailing = canonical.clone();
    trailing.push(0);
    assert!(matches!(
        PieceList::decode(&trailing),
        Err(Error::Cbor(_)) | Err(Error::NotCanonical)
    ));
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn bytes_that_end_inside_a_list_are_refused() {
    assert!(PieceList::decode(&[]).is_err());

    let whole = list_of(&[10]).encode();
    for cut_at in 1..whole.len() {
        assert!(
            PieceList::decode(&whole[..cut_at]).is_err(),
            "a list cut at {cut_at} of {} bytes",
            whole.len()
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.piece.list.unknown")]
fn a_list_naming_an_unknown_cutter_reads_and_says_so() {
    let mut bytes = PieceList::empty().encode();
    let at = bytes
        .windows(7)
        .position(|window| window == b"fastcdc")
        .expect("the cutter's name");
    bytes.splice(at..at + 7, b"rampcdc".to_vec());

    let list = PieceList::decode(&bytes).expect("a list cut by a cutter this build does not have");
    assert_eq!(list.spec().cutter, "rampcdc");
    assert_eq!(list.spec().gear, GEAR_FASTCDC_2020);
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn a_cutter_name_is_written_as_its_utf8_bytes_not_its_characters() {
    // A list states its cutter as DAG-CBOR text: the bytes UTF-8 writes and how
    // many of them, whatever the name spells. The Lean model reads names as
    // ASCII, where a character and a byte are one, and a list of an unknown
    // cutter still reads, so this holds the crate to the bytes a peer receives
    // for a name outside that.
    let name = "cut\u{e9}r";
    let mut spec = CutSpec::fastcdc_v1(sizes());
    spec.cutter = name.to_string();
    let bytes = PieceList::with_spec(spec).encode();

    assert_eq!(name.chars().count(), 5, "five characters");
    assert_eq!(name.len(), 6, "six bytes");
    let at = bytes
        .windows(name.len())
        .position(|window| window == name.as_bytes())
        .expect("the cutter's name");
    // Key "c" then text of six bytes: the length counts bytes, not characters,
    // so `é` spends its two bytes and the header is 0x66, not the 0x65 a
    // character count would write.
    assert_eq!(bytes[at - 3..at], [0x61, b'c', 0x66]);
    assert_eq!(
        PieceList::decode(&bytes)
            .expect("a list this code wrote")
            .spec()
            .cutter,
        name
    );
}

#[test]
#[mantra_macros::req_test("defra.piece.list.unknown")]
fn a_re_cut_of_a_list_naming_an_unknown_cutter_is_refused() {
    let mut bytes = PieceList::empty().encode();
    let at = bytes
        .windows(7)
        .position(|window| window == b"fastcdc")
        .expect("the cutter's name");
    bytes.splice(at..at + 7, b"rampcdc".to_vec());

    let list = PieceList::decode(&bytes).expect("a list cut by a cutter this build does not have");
    assert_eq!(
        list.spec().cutter().map(|_| ()).map_err(|error| error.to_string()),
        Err("cannot re-cut a piece list cut by cutter rampcdc version 1 at normalization 1 over gear table fastcdc-2020".to_string())
    );
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn a_list_of_another_piece_hash_or_codec_is_refused() {
    // The map's "h" and "k" say how a piece is addressed. A list naming another
    // hash, or another codec, addresses pieces this build cannot check.
    let canonical = list_of(&[10]).encode();
    let hash_at = canonical
        .windows(9)
        .position(|window| window == [0x61, b'h', 0x66, b'b', b'l', b'a', b'k', b'e', b'3'])
        .expect("the hash pair");
    let mut other = canonical.clone();
    other.splice(hash_at + 3..hash_at + 9, b"sha256".to_vec());
    assert_eq!(
        PieceList::decode(&other),
        Err(Error::UnsupportedPieceFormat {
            hash: "sha256".to_string(),
            codec: 85,
        })
    );

    let codec_at = canonical
        .windows(4)
        .position(|window| window == [0x61, b'k', 0x18, 0x55])
        .expect("the codec pair");
    let mut other_codec = canonical.clone();
    other_codec[codec_at + 3] = 0x56;
    assert_eq!(
        PieceList::decode(&other_codec),
        Err(Error::UnsupportedPieceFormat {
            hash: "blake3".to_string(),
            codec: 86,
        })
    );
}

#[test]
#[mantra_macros::req_test("defra.piece.list.unknown")]
fn a_list_of_a_cutter_version_normalization_or_gear_this_build_lacks_reads_and_says_so() {
    // Only the cutter's name has a test of its own; the other three fields are
    // as much a part of the cut, so each is refused on a re-cut by name.
    let canonical = list_of(&[10]).encode();
    let cutter_version_at = canonical
        .windows(3)
        .position(|window| window == [0x61, b'n', 0x01])
        .and_then(|at| {
            canonical[at..]
                .windows(3)
                .position(|window| window == [0x61, b'v', 0x01])
                .map(|offset| at + offset)
        })
        .expect("the spec's version, after its normalization");

    let mut other_version = canonical.clone();
    other_version[cutter_version_at + 2] = 2;
    let list = PieceList::decode(&other_version).expect("a version this build does not cut");
    assert_eq!(list.spec().version, 2);
    assert_eq!(
        list.spec().cutter().map(|_| ()).map_err(|error| error.to_string()),
        Err("cannot re-cut a piece list cut by cutter fastcdc version 2 at normalization 1 over gear table fastcdc-2020".to_string())
    );

    let normalization_at = canonical
        .windows(3)
        .position(|window| window == [0x61, b'n', 0x01])
        .expect("the normalization level");
    let mut other_normalization = canonical.clone();
    other_normalization[normalization_at + 2] = 2;
    let list = PieceList::decode(&other_normalization).expect("a level this build does not cut");
    assert_eq!(list.spec().normalization, 2);
    assert_eq!(
        list.spec().cutter().map(|_| ()).map_err(|error| error.to_string()),
        Err("cannot re-cut a piece list cut by cutter fastcdc version 1 at normalization 2 over gear table fastcdc-2020".to_string())
    );

    let mut other_gear = canonical.clone();
    let gear_at = other_gear
        .windows(12)
        .position(|window| window == b"fastcdc-2020")
        .expect("the gear table's name");
    other_gear.splice(gear_at..gear_at + 12, b"fastcdc-2019".to_vec());
    let list = PieceList::decode(&other_gear).expect("a gear table this build does not have");
    assert_eq!(list.spec().gear, "fastcdc-2019");
    assert_eq!(
        list.spec().cutter().map(|_| ()).map_err(|error| error.to_string()),
        Err("cannot re-cut a piece list cut by cutter fastcdc version 1 at normalization 1 over gear table fastcdc-2019".to_string())
    );
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn a_later_layout_version_is_refused_whatever_else_it_changes() {
    // A v2 reader's first question is the layout version, so a v2 list is a
    // version refusal even when it also adds a key a v1 reader has never seen.
    let canonical = list_of(&[10]).encode();
    let at = canonical
        .windows(3)
        .rposition(|window| window == [0x61, b'v', VERSION])
        .expect("the layout version");

    let mut renamed = canonical.clone();
    renamed[at + 2] = 2;
    assert_eq!(PieceList::decode(&renamed), Err(Error::UnknownVersion(2)));

    let mut added = renamed.clone();
    assert_eq!(added[0], 0xa5, "a v1 list is a map of five pairs");
    added[0] = 0xa6;
    added.extend_from_slice(&[0x61, b'z', 0x01]);
    assert_eq!(PieceList::decode(&added), Err(Error::UnknownVersion(2)));
}

#[test]
#[mantra_macros::req_test("defra.piece.list.unknown")]
fn sizes_a_list_states_are_read_but_never_reach_a_cutter() {
    // A peer may state sizes this build cannot cut at. The list still reads —
    // its entries and offsets work — and only a re-cut is refused, because the
    // sizes a cutter takes are the ones `PieceSizes::new` bounds.
    let canonical = list_of(&[10]).encode();
    let average_at = canonical
        .windows(7)
        .position(|window| window == [0x61, b'a', 0x1a, 0x00, 0x02, 0x00, 0x00])
        .expect("the average size");
    let mut zero_average = canonical.clone();
    zero_average.splice(average_at..average_at + 7, [0x61, b'a', 0x00]);

    let list = PieceList::decode(&zero_average).expect("a list of sizes this build cannot cut");
    assert_eq!(list.spec().sizes.avg(), 0);
    assert_eq!(list.len(), 1);
    assert_eq!(list.locate(0), Some((0, 0)));
    assert!(matches!(
        list.spec().cutter(),
        Err(Error::SizesUnordered { avg: 0, .. })
    ));
    assert!(pieces::PieceCutter::for_spec(list.spec()).is_err());

    // A ceiling past the four mebibytes a piece may reach is refused too.
    let maximum_at = canonical
        .windows(7)
        .position(|window| window == [0x61, b'x', 0x1a, 0x00, 0x08, 0x00, 0x00])
        .expect("the maximum size");
    let over = pieces::MAX_SIZE_CEILING + 1;
    let mut huge_maximum = canonical.clone();
    huge_maximum.splice(
        maximum_at..maximum_at + 7,
        [0x61, b'x', 0x1a].into_iter().chain(over.to_be_bytes()),
    );
    let list = PieceList::decode(&huge_maximum).expect("a list of sizes this build cannot cut");
    assert_eq!(list.spec().sizes.max(), over);
    assert_eq!(
        list.spec().cutter().map(|_| ()),
        Err(Error::MaxTooLarge {
            max: over,
            ceiling: pieces::MAX_SIZE_CEILING,
        })
    );
}

#[test]
#[mantra_macros::req_test("defra.piece.list")]
fn a_piece_of_no_bytes_is_refused() {
    assert_eq!(
        PieceList::empty().push(PieceHash::of(b""), 0),
        Err(Error::PieceLength { len: 0 })
    );

    // …and refused coming back in, where the bytes are a peer's.
    let mut list = PieceList::empty();
    list.push(PieceHash::of(b"a"), 1)
        .expect("a length a piece may be");
    let bytes = list.encode();
    let at = bytes
        .windows(33)
        .position(|window| window[32] == 0x01 && window[..32] == *PieceHash::of(b"a").as_bytes())
        .expect("the one entry");
    let mut zero = bytes.clone();
    zero[at + 32] = 0;
    assert_eq!(PieceList::decode(&zero), Err(Error::PieceLength { len: 0 }));
}

#[test]
#[mantra_macros::req_test("defra.piece.list")]
fn a_piece_longer_than_a_piece_may_be_is_refused() {
    let over = pieces::MAX_SIZE_CEILING + 1;
    assert_eq!(
        PieceList::empty().push(PieceHash::of(b""), over),
        Err(Error::PieceLength { len: over })
    );
    assert_eq!(
        PieceList::empty().push(PieceHash::of(b""), u32::MAX),
        Err(Error::PieceLength { len: u32::MAX })
    );
}

#[test]
#[mantra_macros::req_test("defra.piece.list")]
fn a_list_of_pieces_out_of_order_is_refused() {
    let pieces = cut(&noise(120_000), sizes());
    assert!(pieces.len() > 2);

    // The first piece left out: the list would start at piece one.
    assert_eq!(
        PieceList::from_pieces(CutSpec::fastcdc_v1(sizes()), &pieces[1..]),
        Err(Error::PieceOrder { index: 1 })
    );

    // Two pieces swapped: the second to arrive is the wrong one.
    let mut swapped = pieces.clone();
    swapped.swap(0, 1);
    assert_eq!(
        PieceList::from_pieces(CutSpec::fastcdc_v1(sizes()), &swapped),
        Err(Error::PieceOrder { index: 1 })
    );

    // The pieces of a value, back to front.
    let mut reversed = pieces.clone();
    reversed.reverse();
    assert_eq!(
        PieceList::from_pieces(CutSpec::fastcdc_v1(sizes()), &reversed),
        Err(Error::PieceOrder {
            index: (pieces.len() - 1) as u64,
        })
    );

    // A piece twice: the second copy does not follow the last piece.
    let mut twice = pieces.clone();
    twice.insert(1, pieces[0].clone());
    assert_eq!(
        PieceList::from_pieces(CutSpec::fastcdc_v1(sizes()), &twice),
        Err(Error::PieceOrder { index: 0 })
    );
}

#[test]
#[mantra_macros::req_test("defra.piece.list.spec")]
fn a_list_reads_back_a_piece_cut_short() {
    // One piece with its length dropped: the entry ends early.
    let mut bytes = list_of(&[10]).encode();
    bytes.truncate(bytes.len() - 1);
    assert!(PieceList::decode(&bytes).is_err());
}

#[test]
#[mantra_macros::req_test("defra.piece.offset")]
fn a_list_of_a_value_says_which_piece_each_byte_is_in() {
    let bytes = noise(120_000);
    let list = list_of_value(&bytes, sizes());
    assert_eq!(list.locate(0), Some((0, 0)));
    assert_eq!(list.locate(list.total_len()), None);

    // Where the list says a piece starts is where the list says the piece
    // before it holds: the two agree at every boundary.
    let mut at = 0u64;
    for (index, entry) in list.entries().iter().enumerate() {
        assert_eq!(list.locate(at), Some((index, 0)));
        assert_eq!(
            list.locate(at + u64::from(entry.len()) - 1),
            Some((index, entry.len() - 1))
        );
        at += u64::from(entry.len());
    }
    assert_eq!(at, list.total_len());
}

#[test]
#[mantra_macros::req_test("defra.piece.cut")]
fn a_list_holds_a_value_of_one_piece_and_a_cutter_holds_the_same() {
    let bytes = noise(1_000);
    let pieces = PieceCutter::cut(&bytes, sizes());
    let list =
        PieceList::from_pieces(CutSpec::fastcdc_v1(sizes()), &pieces).expect("pieces in order");
    assert_eq!(list.len(), 1);
    assert_eq!(list.total_len(), 1_000);
    assert_eq!(list.entries()[0].len(), 1_000);
    assert_eq!(list.entries()[0].hash(), PieceHash::of(&bytes));
    assert!(!list.entries()[0].is_empty());
}

#[test]
#[mantra_macros::req_test("defra.piece.list")]
fn a_list_says_what_it_holds_when_printed() {
    let list = list_of(&[10, 20]);
    assert_eq!(format!("{list:?}"), "PieceList(2 pieces, 30 bytes)");
    assert_eq!(
        format!("{:?}", list.entries()[0]),
        format!("Entry({}+10)", list.entries()[0].hash())
    );
}
