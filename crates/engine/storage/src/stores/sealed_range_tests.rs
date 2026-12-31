//! The sealed value reader over a real in-memory engine.

use std::sync::Arc;

use crypto::encryption::nonce::{deterministic_nonce_enabled, set_deterministic_nonce};
use defra_core::{PieceKey, SealRef};
use pieces::{CutSpec, PieceCutter, PieceList, PieceSizes};

use super::{
    plain_len, read_sealed, seal_blocks, sealed_len, sealed_range, BlockSealer, NONCE, OVERHEAD,
    PLAIN,
};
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

/// A sealed value's stored bytes: its blocks, each nonce, ciphertext and tag.
fn sealed_bytes(plain: &[u8], key: &PieceKey) -> Vec<u8> {
    seal_blocks(plain, key).expect("seal")
}

/// Stores `sealed` under `key`, and the seal naming it.
async fn stored_sealed_bytes(
    pieces: &PieceStore,
    sealed: &[u8],
    key: &PieceKey,
) -> (SealRef, Vec<u32>) {
    let sizes = small_sizes();
    let cut = PieceCutter::cut(sealed, sizes);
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

/// Stores `plain` sealed with `key`, and the seal naming it.
async fn stored_sealed(pieces: &PieceStore, plain: &[u8], key: &PieceKey) -> (SealRef, Vec<u32>) {
    stored_sealed_bytes(pieces, &sealed_bytes(plain, key), key).await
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
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn a_value_sealed_in_parts_opens_as_the_whole() {
    workers::block_on(async {
        let (_, pieces) = open_store();
        let block = PLAIN as usize;
        for size in [
            0,
            1,
            block - 1,
            block,
            block + 1,
            2 * block,
            2 * block + 100,
        ] {
            for part in [1000, block, 3 * block] {
                let plain = value(size, 0x3333_4444_5555_6666);
                let mut sealer = BlockSealer::new(key(3));
                let mut stored = Vec::new();
                for bytes in plain.chunks(part) {
                    stored.extend(sealer.push(bytes).unwrap());
                }
                stored.extend(sealer.finish().unwrap());
                assert_eq!(
                    stored.len() as u64,
                    sealed_len(size as u64),
                    "{size} by {part}"
                );

                let (seal, _) = stored_sealed_bytes(&pieces, &stored, &key(3)).await;
                let opened = read_sealed(&pieces, seal, 0, size as u64).await.unwrap();
                assert!(opened == plain, "{size} by {part}");
            }
        }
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
#[mantra_macros::req_test("defra.piece.access.encrypted")]
fn ranges_across_blocks_read_back() {
    workers::block_on(async {
        let (_, pieces) = open_store();
        let plain = value(200_000, 0x8888_9999_aaaa_bbbb);
        let (seal, _) = stored_sealed(&pieces, &plain, &key(10)).await;
        let size = plain.len() as u64;
        let border = PLAIN;
        let last = size - 1;

        for (offset, len) in [
            (0, 10),
            (border - 5, 5),
            (border, 5),
            (border - 5, 16),
            (border - 5, 2 * border + 10),
            (last, 1),
        ] {
            let kept = len.min(size - offset);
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
#[mantra_macros::req_test("defra.piece.access.encrypted")]
fn lengths_around_a_block_border() {
    workers::block_on(async {
        let seal_key = key(11);
        for len in [0, 1, PLAIN - 1, PLAIN, PLAIN + 1, 2 * PLAIN, 2 * PLAIN + 1] {
            let (_, pieces) = open_store();
            let plain = value(len as usize, 0xcccc_dddd_eeee_ffff);
            let sealed = sealed_bytes(&plain, &seal_key);

            assert_eq!(
                sealed.len() as u64,
                sealed_len(len),
                "sealed length of {len}"
            );
            assert_eq!(
                plain_len(sealed.len() as u64),
                Some(len),
                "plain length of {len}"
            );

            let (seal, _) = stored_sealed_bytes(&pieces, &sealed, &seal_key).await;
            let bytes = read_sealed(&pieces, seal, 0, len)
                .await
                .expect("the whole value");
            assert_eq!(bytes, plain, "value of {len}");
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.access.encrypted")]
fn a_moved_block_does_not_open() {
    workers::block_on(async {
        let (_, pieces) = open_store();
        let seal_key = key(12);
        let plain = value(140_000, 0x1212_3434_5656_7878);
        let sealed = sealed_bytes(&plain, &seal_key);
        let block = sealed_len(PLAIN) as usize;
        let (first, rest) = sealed.split_at(block);
        let (second, tail) = rest.split_at(block);
        let mut moved = Vec::with_capacity(sealed.len());
        moved.extend_from_slice(second);
        moved.extend_from_slice(first);
        moved.extend_from_slice(tail);
        let (seal, _) = stored_sealed_bytes(&pieces, &moved, &seal_key).await;

        for offset in [0, PLAIN] {
            let error = read_sealed(&pieces, seal, offset, 10)
                .await
                .expect_err("a moved block does not open");
            let crate::Error::Piece(failure) = error else {
                panic!("a broken block keeps its piece cause: {error}");
            };
            assert!(matches!(failure.cause(), PieceError::SealBroken { .. }));
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.access.encrypted")]
fn a_changed_byte_fails_a_range() {
    workers::block_on(async {
        let (_, pieces) = open_store();
        let seal_key = key(13);
        let plain = value(140_000, 0x1313_2424_3535_4646);
        let mut sealed = sealed_bytes(&plain, &seal_key);
        let block = sealed_len(PLAIN) as usize;
        // A ciphertext byte of the second block.
        sealed[block + 100] ^= 1;
        let (seal, _) = stored_sealed_bytes(&pieces, &sealed, &seal_key).await;

        let error = read_sealed(&pieces, seal, PLAIN + 10, 5)
            .await
            .expect_err("a changed byte fails its block");
        let crate::Error::Piece(failure) = error else {
            panic!("a changed byte keeps its piece cause: {error}");
        };
        assert!(matches!(failure.cause(), PieceError::SealBroken { .. }));

        let bytes = read_sealed(&pieces, seal, 0, 10)
            .await
            .expect("the first block is untouched");
        assert_eq!(bytes, plain[..10]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.access.encrypted")]
#[serial_test::serial]
fn equal_blocks_are_stored_differently() {
    const TAG: usize = OVERHEAD as usize - NONCE;
    let plain = vec![0x5a; 2 * PLAIN as usize];
    let block = sealed_len(PLAIN) as usize;

    // Blocks never share a nonce, not even where tests fix the others.
    let saved = deterministic_nonce_enabled();
    set_deterministic_nonce(true);
    let sealed = sealed_bytes(&plain, &key(14));
    set_deterministic_nonce(saved);

    assert_ne!(sealed[..NONCE], sealed[block..block + NONCE]);
    // The tag covers the block's number, so it differs even under one nonce.
    assert_ne!(
        sealed[NONCE..block - TAG],
        sealed[block + NONCE..2 * block - TAG]
    );
}

#[test]
fn plain_len_refuses_lengths_no_value_has() {
    for stored in [0, 27, 65536 + 27, 65536 + 28] {
        assert_eq!(plain_len(stored), None, "stored length {stored}");
    }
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
        let (seal, _) = stored_sealed_bytes(&pieces, &sealed, &wrong).await;

        let error = read_sealed(&pieces, seal, 0, 20_000)
            .await
            .expect_err("a wrong key refuses the read");
        let crate::Error::Piece(failure) = error else {
            panic!("a wrong key keeps its piece cause: {error}");
        };
        assert!(matches!(failure.cause(), PieceError::SealBroken { .. }));
    })
    .unwrap();
}

/// A range read needs only the list, the seal and the pieces under the stored
/// range `sealed_range` names, and answers the same bytes as the whole store.
#[test]
fn a_sealed_range_reads_only_the_stored_range_it_names() {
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
            let range = sealed_range(offset, len, stored).expect("inside the value");
            let region = list
                .range(range.start, range.end - range.start)
                .expect("inside the list");
            for entry in &list.entries()[region.from..=region.to] {
                let bytes = pieces.get(entry.hash()).await.unwrap().unwrap();
                partial.put(&bytes).await.unwrap();
            }

            let expected = read_sealed(&pieces, seal, offset, len).await.unwrap();
            let bytes = read_sealed(&partial, seal, offset, len).await.unwrap();

            assert_eq!(bytes, expected, "range ({offset}, {len})");
        }
    })
    .unwrap();
}
