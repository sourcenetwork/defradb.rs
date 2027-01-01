//! Where a piece's bytes land in the store, and the header that names its parts.

use std::ops::Range;

use cid::Cid;
use pieces::PieceHash;

use super::{
    cid_bytes, decode_header, decode_whole, encode_whole, place, place_at, push_leb128, Header,
    LayoutError, Placement, CAP, PART_LEN, TAG_LEN,
};

/// A part length small enough to split a test's piece at every boundary.
const PART: usize = 64;

fn place_small(len: usize) -> Placement {
    place_at(len, PART)
}

fn parts(placement: &Placement) -> (usize, u32) {
    match placement {
        Placement::Whole => panic!("a whole placement has no parts"),
        Placement::Parts {
            part_len, count, ..
        } => (*part_len, *count),
    }
}

fn value(len: usize) -> Vec<u8> {
    (0..len).map(|at| (at % 251) as u8).collect()
}

#[test]
fn a_header_round_trips() {
    for len in [PART_LEN + 1, 2 * PART_LEN, 1 << 22] {
        let header = Header {
            len,
            part_len: PART_LEN,
            count: 0,
        };
        let bytes = header.encode();
        assert_eq!(bytes[0], 1);
        assert_eq!(bytes[1], 1);
        let decoded = decode_header(&bytes).expect("a header this code wrote");
        assert_eq!(decoded.len, len);
        assert_eq!(decoded.part_len, PART_LEN);
        assert_eq!(decoded.count, (len as u64).div_ceil(PART_LEN as u64) as u32);
    }
}

/// Every prefix of a header this format writes is refused as truncated, and a
/// header cut to any length names no piece.
#[test]
fn a_header_is_refused_when_it_names_nothing() {
    let header = Header {
        len: 3 * PART_LEN,
        part_len: PART_LEN,
        count: 3,
    }
    .encode();
    assert_eq!(decode_header(&header).map(|h| h.len), Ok(3 * PART_LEN));

    let mut wrong_version = header.clone();
    wrong_version[0] = 2;
    assert_eq!(decode_header(&wrong_version), Err(LayoutError::Version(2)));

    let mut wrong_tag = header.clone();
    wrong_tag[1] = 0;
    assert_eq!(decode_header(&wrong_tag), Err(LayoutError::NotHeader));

    for cut in 0..header.len() {
        assert_eq!(
            decode_header(&header[..cut]),
            Err(LayoutError::Truncated),
            "a header cut to {cut} bytes decodes"
        );
    }

    let mut trailing = header.clone();
    trailing.push(0);
    assert_eq!(decode_header(&trailing), Err(LayoutError::Trailing(1)));
    trailing.extend_from_slice(b"junk");
    assert_eq!(decode_header(&trailing), Err(LayoutError::Trailing(5)));

    assert_eq!(decode_header(&[1, 1, 10, 0]), Err(LayoutError::ZeroPartLen));

    // A varint that never ends, and one that sets bits above a u64.
    assert_eq!(decode_header(&[1, 1, 0x80]), Err(LayoutError::Truncated));
    assert_eq!(
        decode_header(&[1, 1, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f]),
        Err(LayoutError::Overflow)
    );
    assert_eq!(decode_header(&[]), Err(LayoutError::Truncated));
}

/// One piece has one stored form: a part length out of the format, a length
/// that fits under one key, and a length no piece reaches are all refused, so
/// one piece key never holds two readings of one piece.
#[test]
fn a_header_is_refused_when_its_fields_are_not_this_formats() {
    for len in [PART_LEN + 1, 3 * PART_LEN] {
        let mut padded_part_len = vec![1, 1];
        push_leb128(&mut padded_part_len, len as u64);
        push_leb128(&mut padded_part_len, PART as u64);
        assert_eq!(
            decode_header(&padded_part_len),
            Err(LayoutError::PartLen(PART as u64))
        );
    }

    for len in [0usize, 1, PART_LEN - 1, PART_LEN] {
        let mut header = vec![1, 1];
        push_leb128(&mut header, len as u64);
        push_leb128(&mut header, PART_LEN as u64);
        assert_eq!(decode_header(&header), Err(LayoutError::Whole(len)));
    }

    let ceiling = pieces::MAX_SIZE_CEILING as u64;
    for len in [ceiling + 1, ceiling * 2] {
        let mut header = vec![1, 1];
        push_leb128(&mut header, len);
        push_leb128(&mut header, PART_LEN as u64);
        assert_eq!(
            decode_header(&header),
            Err(LayoutError::TooBig {
                len,
                ceiling: ceiling as usize
            })
        );
    }

    // A padded varint would make a second set of bytes name one header.
    let canonical = Header {
        len: 3 * PART_LEN,
        part_len: PART_LEN,
        count: 3,
    }
    .encode();
    let mut padded_len = canonical.clone();
    padded_len.splice(2..3, [canonical[2] | 0x80, 0x00]);
    assert_eq!(
        decode_header(&padded_len),
        Err(LayoutError::VarintNotMinimal)
    );
    let at = 2
        + canonical[2..]
            .iter()
            .take_while(|b| **b & 0x80 != 0)
            .count()
        + 1;
    let mut padded_part_len = canonical.clone();
    padded_part_len.splice(at..at + 1, [canonical[at] | 0x80, 0x00]);
    assert_eq!(
        decode_header(&padded_part_len),
        Err(LayoutError::VarintNotMinimal)
    );
    assert!(decode_header(&canonical).is_ok());
}

/// The cap bounds a piece's own length, its two tag bytes stored outside it.
#[test]
#[mantra_macros::req_test("defra.piece.layout.split")]
fn a_stored_value_never_exceeds_the_cap() {
    for cap in [PART, PART_LEN] {
        for (len, whole) in [
            (cap - 1, true),
            (cap, true),
            (cap + 1, false),
            (3 * cap, false),
        ] {
            let placement = place_at(len, cap);
            assert_eq!(
                matches!(placement, Placement::Whole),
                whole,
                "a piece of {len} bytes at a cap of {cap}"
            );
            let header = placement.header().map(|header| header.encode());
            if let Some(header) = &header {
                assert!(header.len() <= cap, "a header of {len} bytes fits the cap");
            }
            let stored = match &header {
                Some(header) => header.len(),
                None => encode_whole(&value(len)).len(),
            };
            let ceiling = if whole { cap + TAG_LEN } else { cap };
            assert!(
                stored <= ceiling,
                "{len} bytes are stored in {stored} at a cap of {cap}"
            );
        }
    }

    for len in [1usize, PART - 1, PART] {
        assert_eq!(place_small(len), Placement::Whole);
        assert!(encode_whole(&value(len)).len() <= PART + TAG_LEN);
    }
    assert!(matches!(place_small(PART + 1), Placement::Parts { .. }));
}

/// A piece is laid out by the format's own part length, whatever the node: the
/// cap is a fixed constant, never a setting.
#[test]
#[mantra_macros::req_test("defra.piece.layout.same_root")]
fn the_layout_is_the_formats_not_a_nodes() {
    assert_eq!(PART_LEN, 196_608);
    assert_eq!(PART_LEN, CAP);
    assert_eq!(place(PART_LEN), Placement::Whole);
    assert!(matches!(place(PART_LEN + 1), Placement::Parts { .. }));
    let Placement::Parts { part_len, .. } = place(PART_LEN + 7) else {
        panic!("a byte past the cap is split");
    };
    assert_eq!(part_len, PART_LEN);
}

#[test]
fn the_parts_tile_the_value() {
    for len in [PART + 1, PART + 2, 2 * PART, 3 * PART + 17] {
        let placement = place_small(len);
        let (part_len, count) = parts(&placement);
        assert_eq!(placement.part_bytes(count - 1).end, len);
        let mut at = 0;
        for index in 0..count {
            let held = placement.part_bytes(index);
            assert_eq!(held.start, at);
            assert!(held.end - held.start <= part_len);
            at = held.end;
        }
        assert_eq!(at, len);
        assert_eq!(placement.part_bytes(count), 0..0);
    }
    assert_eq!(Placement::Whole.part_bytes(0), 0..0);
}

#[test]
fn a_part_holds_the_bytes_the_value_has_there() {
    let len = 3 * PART + 17;
    let bytes = value(len);
    let placement = place_small(len);
    let (_, count) = parts(&placement);
    let mut rebuilt = Vec::with_capacity(len);
    for index in 0..count {
        rebuilt.extend_from_slice(&bytes[placement.part_bytes(index)]);
    }
    assert_eq!(rebuilt, bytes);
}

#[test]
fn a_whole_value_and_a_header_are_never_the_same_bytes() {
    let len = PART_LEN + 17;
    let header = place(len)
        .header()
        .expect("a byte past the part length is split")
        .encode();
    assert_eq!(decode_header(&header).map(|h| h.len), Ok(len));
    assert_eq!(decode_whole(&header), Err(LayoutError::NotWhole));

    for len in [0usize, 1, 2, 3, 7, PART - 2] {
        let whole = encode_whole(&value(len));
        assert_eq!(decode_header(&whole), Err(LayoutError::NotHeader));
        assert_eq!(decode_whole(&whole), Ok(value(len).as_slice()));
        assert_ne!(whole, header);

        // A piece that starts with a header's bytes is still a whole piece:
        // its own tag comes before them.
        let pretending: Vec<u8> = [&[1u8, 1, 10, PART as u8][..], b"bytes"].concat();
        assert!(decode_header(&pretending).is_err());
        let whole = encode_whole(&pretending);
        assert_eq!(decode_header(&whole), Err(LayoutError::NotHeader));
        assert_eq!(decode_whole(&whole), Ok(pretending.as_slice()));
    }

    assert_eq!(decode_whole(&[1, 1, 0, 10]), Err(LayoutError::NotWhole));
    assert_eq!(decode_whole(&[]), Err(LayoutError::Truncated));
    assert_eq!(decode_whole(&[9]), Err(LayoutError::Version(9)));
}

#[test]
fn a_whole_value_past_the_cap_is_refused() {
    let over = encode_whole(&value(CAP + 1));
    assert_eq!(
        decode_whole(&over),
        Err(LayoutError::TooBig {
            len: (CAP + 1) as u64,
            ceiling: CAP
        })
    );
    assert_eq!(
        decode_whole(&encode_whole(&value(CAP))),
        Ok(&value(CAP)[..])
    );
}

#[test]
fn parts_for_range_agrees_with_a_brute_force_walk() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |top: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % top as u64) as usize
    };

    for _ in 0..400 {
        let len = PART + 1 + next(4 * PART);
        let placement = place_small(len);
        let (part_len, count) = parts(&placement);
        let start = next(len + 1);
        let end = start + next(len + 1 - start);
        if start == end {
            assert_eq!(placement.parts_for_range(start, end), 0..0);
            continue;
        }

        let expected: Vec<u32> = (0..count)
            .filter(|index| {
                let at = *index as usize * part_len;
                let held = at..(at + part_len).min(len);
                held.start < end && start < held.end
            })
            .collect();
        let named: Range<u32> = placement.parts_for_range(start, end);
        assert_eq!(named.clone().collect::<Vec<_>>(), expected);

        let slices: Vec<(u32, Range<usize>)> = placement.slices_for_range(start, end).collect();
        assert_eq!(
            slices.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            expected
        );
        let mut walked = start;
        for (index, held) in slices {
            assert_eq!(held.start, walked, "part {index} of {start}..{end}");
            assert!(held.end > held.start);
            let part = placement.part_bytes(index);
            assert!(part.start <= held.start && held.end <= part.end);
            walked = held.end;
        }
        assert_eq!(walked, end);
    }

    assert_eq!(place_small(37).parts_for_range(0, 37), 0..0);
    assert_eq!(place_small(38).parts_for_range(5, 5), 0..0);
}

/// A placement built from a header naming zero-byte parts serves no part and
/// panics on no range: its parts are all empty.
#[test]
fn a_zero_part_length_placement_has_empty_parts() {
    let placement = Placement::from_header(Header {
        len: 10,
        part_len: 0,
        count: 1,
    });
    assert_eq!(placement.parts_for_range(0, 10), 0..0);
    assert_eq!(placement.part_bytes(0), 0..0);
    assert_eq!(placement.slices_for_range(0, 10).count(), 0);
}

#[test]
fn a_piece_is_keyed_by_a_blake3_raw_cid() {
    let id = PieceHash::of(b"a piece");
    // BLAKE3's digest of the empty input, the crate's own test vector.
    let empty = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
    assert_eq!(hex::encode(PieceHash::of(b"").as_bytes()), empty);
    assert_ne!(id, PieceHash::of(b"another piece"));

    let bytes = cid_bytes(&id);
    assert_eq!(&bytes[..4], &[0x01, 0x55, 0x1e, 0x20]);
    let cid = Cid::try_from(bytes.as_slice()).expect("a CID this code wrote");
    assert_eq!(cid.codec(), 0x55);
    assert_eq!(cid.hash().code(), 0x1e);
    assert_eq!(cid.hash().digest(), id.as_bytes());
    assert_eq!(cid.to_bytes(), bytes);
}
