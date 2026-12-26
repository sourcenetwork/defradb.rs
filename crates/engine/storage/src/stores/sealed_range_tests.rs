//! The sealed value reader over a real in-memory engine.

use std::sync::Arc;

use defra_core::{PieceKey, SealRef};
use pieces::{CutSpec, PieceCutter, PieceList, PieceSizes};

use super::{read_sealed, sealed_ranges};
use crate::backends::RegolithStore;
use crate::corekv::engine_retry_options;
use crate::stores::piece_range::RangeError;
use crate::stores::piece_store::{PieceError, PieceStore};

/// Bytes no compressor could shrink, so a piece is never a long repeated run.
fn value(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// Small pieces, all stored whole, so a range crosses several of them.
fn small_sizes() -> PieceSizes {
    PieceSizes::new(4096, 4096, 8192).unwrap()
}

fn key(seed: u8) -> PieceKey {
    PieceKey::new([seed; 32])
}

/// A sealed value's stored bytes: nonce, ciphertext and tag.
fn sealed_bytes(plain: &[u8], key: &PieceKey) -> Vec<u8> {
    crypto::encryption::aes::encrypt_aes(plain, key.as_bytes(), &[], true)
        .expect("seal")
        .0
}

/// Stores `plain` sealed with `key`, and the seal naming it.
async fn stored_sealed(pieces: &PieceStore, plain: &[u8], key: &PieceKey) -> (SealRef, Vec<u32>) {
    let sealed = sealed_bytes(plain, key);
    let sizes = small_sizes();
    let cut = PieceCutter::cut(&sealed, sizes);
    for piece in &cut {
        pieces.put(piece.bytes()).await.unwrap();
    }
    let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut).unwrap();
    let lens = cut.iter().map(|piece| piece.len()).collect();
    let root = pieces.put_list(&list).await.unwrap();
    pieces.put_seal(root, key).await.unwrap();
    (
        SealRef {
            root,
            key: key.id(),
        },
        lens,
    )
}

fn open_store() -> (Arc<RegolithStore>, PieceStore) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let pieces = PieceStore::new(Arc::clone(&store), engine_retry_options(5))
        .expect("a store that takes a part");
    (store, pieces)
}

#[test]
fn the_whole_value_opens_and_checks_the_tag() {
    workers::block_on(async {
        let (_, pieces) = open_store();
        let plain = value(100_000, 0x1111_2222_3333_4444);
        let (seal, _) = stored_sealed(&pieces, &plain, &key(1)).await;

        let bytes = read_sealed(&pieces, seal, 0, plain.len() as u64)
            .await
            .expect("the whole value");

        assert_eq!(bytes, plain);
    })
    .unwrap();
}

#[test]
fn ranges_at_the_start_inside_across_and_to_the_last_byte() {
    workers::block_on(async {
        let (_, pieces) = open_store();
        let plain = value(100_000, 0x2222_3333_4444_5555);
        let (seal, lens) = stored_sealed(&pieces, &plain, &key(2)).await;
        assert!(lens.len() >= 4, "the value cut into {} pieces", lens.len());

        let first: u64 = lens[0].into();
        let inside = first / 2;
        let across = first - 7;
        let last = plain.len() as u64 - 1;
        for (offset, len) in [(0, 1), (inside, 3), (across, 40), (last, 1), (10, 50_000)] {
            let kept = len.min(last + 1 - offset);
            let bytes = read_sealed(&pieces, seal, offset, len)
                .await
                .expect("a range");
            assert_eq!(
                bytes,
                plain[offset as usize..(offset + kept) as usize],
                "range ({offset}, {len})"
            );
        }
    })
    .unwrap();
}

#[test]
fn a_range_past_the_end_is_clamped_to_it() {
    workers::block_on(async {
        let (_, pieces) = open_store();
        let plain = value(20_000, 0x3333_4444_5555_6666);
        let (seal, _) = stored_sealed(&pieces, &plain, &key(3)).await;

        let bytes = read_sealed(&pieces, seal, 19_990, 100)
            .await
            .expect("a range to the end");

        assert_eq!(bytes, plain[19_990..]);
    })
    .unwrap();
}

#[test]
fn a_range_starting_at_the_end_is_refused() {
    workers::block_on(async {
        let (_, pieces) = open_store();
        let plain = value(20_000, 0x4444_5555_6666_7777);
        let (seal, _) = stored_sealed(&pieces, &plain, &key(4)).await;

        let error = read_sealed(&pieces, seal, 20_000, 10)
            .await
            .expect_err("a range at the end is refused");

        let crate::Error::Range(failure) = error else {
            panic!("a past-end refusal keeps its range cause: {error}");
        };
        assert!(matches!(
            failure.cause(),
            RangeError::PastEnd {
                offset: 20_000,
                size: 20_000
            }
        ));
    })
    .unwrap();
}

#[test]
fn a_sealed_value_with_no_stored_key_is_refused() {
    workers::block_on(async {
        let (_, pieces) = open_store();
        let plain = value(20_000, 0x5555_6666_7777_8888);
        let (seal, _) = stored_sealed(&pieces, &plain, &key(5)).await;

        let missing = read_sealed(
            &pieces,
            SealRef {
                root: seal.root,
                key: key(6).id(),
            },
            0,
            10,
        )
        .await
        .expect_err("a missing key is refused");

        assert_eq!(
            missing.to_string(),
            format!("no key is stored for sealed value {}", seal.root)
        );
        let crate::Error::Piece(failure) = missing else {
            panic!("a missing key keeps its piece cause");
        };
        assert!(matches!(failure.cause(), PieceError::MissingSeal { .. }));
    })
    .unwrap();
}

#[test]
fn a_wrong_key_refuses_the_whole_read() {
    workers::block_on(async {
        let (_, pieces) = open_store();
        let plain = value(20_000, 0x6666_7777_8888_9999);
        let right = key(7);
        let wrong = key(8);
        let sealed = sealed_bytes(&plain, &right);
        let sizes = small_sizes();
        let cut = PieceCutter::cut(&sealed, sizes);
        for piece in &cut {
            pieces.put(piece.bytes()).await.unwrap();
        }
        let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut).unwrap();
        let root = pieces.put_list(&list).await.unwrap();
        // The wrong key is stored under its own id, so only the tag refuses it.
        pieces.put_seal(root, &wrong).await.unwrap();

        let error = read_sealed(
            &pieces,
            SealRef {
                root,
                key: wrong.id(),
            },
            0,
            20_000,
        )
        .await
        .expect_err("a wrong key refuses the read");

        assert!(
            error.to_string().contains("does not open with its key"),
            "{error}"
        );
    })
    .unwrap();
}

/// A range read needs only the list, the seal and the pieces under the stored
/// ranges `sealed_ranges` names, and answers the same bytes as the whole store.
#[test]
fn a_sealed_range_reads_only_the_stored_ranges_it_names() {
    workers::block_on(async {
        let (_, pieces) = open_store();
        let seal_key = key(9);
        let plain = value(200_000, 0x7777_8888_9999_aaaa);
        let (seal, _) = stored_sealed(&pieces, &plain, &seal_key).await;
        let list = pieces.require_list(seal.root).await.unwrap();
        let stored = list.total_len();
        let size = plain.len() as u64;

        for (offset, len) in [(0, 10), (100_000, 500), (0, size), (size - 5, 100)] {
            let (_, partial) = open_store();
            partial.put_list(&list).await.unwrap();
            partial.put_seal(seal.root, &seal_key).await.unwrap();
            let mut places = Vec::new();
            for range in sealed_ranges(offset, len, stored) {
                let Some(region) = list.range(range.start, range.end - range.start) else {
                    continue;
                };
                for place in region.from..=region.to {
                    if !places.contains(&place) {
                        places.push(place);
                    }
                }
            }
            for place in places {
                let hash = list.entries()[place].hash();
                let bytes = pieces.get(hash).await.unwrap().unwrap();
                partial.put(&bytes).await.unwrap();
            }

            let expected = read_sealed(&pieces, seal, offset, len).await.unwrap();
            let bytes = read_sealed(&partial, seal, offset, len).await.unwrap();

            assert_eq!(bytes, expected, "range ({offset}, {len})");
        }
    })
    .unwrap();
}
