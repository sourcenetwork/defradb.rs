//! The piece store over a real in-memory engine: whole and split pieces, range
//! reads, the bytes a read trusts and the ones it refuses, a re-put that writes
//! nothing, a header refused before a read, a store too small for a part.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use pieces::{ListRoot, PieceHash, PieceList, PieceSizes, PieceWriter, ValueId};
use regolith::{Statistics, Ticker};

use super::{PieceError, PieceStore, COMMIT_BYTES};
use crate::backends::{RegolithStore, RegolithStoreOptions};
use crate::corekv::{engine_retry_options, IterOptions, Store};
use crate::keys::{BlobUploadKey, PieceHeldKey, PieceUseKey};
use crate::stores::piece_keys::{list_key, piece_key, piece_part_key, seal_key};
use crate::stores::piece_layout::{
    cid_bytes, decode_header, encode_whole, place, Header, LayoutError, Placement, CAP,
    MAX_PIECE_LEN, PART_LEN, TAG_LEN,
};
use crate::DynStore;

/// A store in memory that takes values of up to `max` bytes.
fn in_memory_taking(max: usize, name: &str) -> Arc<RegolithStore> {
    let mut options = RegolithStoreOptions::memory();
    options.engine = options.engine.max_value_size(max);
    Arc::new(RegolithStore::open_with_options(name, options).expect("a store in memory"))
}

fn store() -> Arc<RegolithStore> {
    Arc::new(RegolithStore::in_memory().unwrap())
}

fn pieces(store: Arc<RegolithStore>) -> PieceStore {
    PieceStore::new(store, engine_retry_options(5)).expect("a store that takes a part")
}

/// The piece store's own cause of a refusal, wrapped by the storage crate.
fn cause(error: &crate::Error) -> &PieceError {
    let crate::Error::Piece(failure) = error else {
        panic!("a piece store refusal keeps its piece cause: {error}");
    };
    failure.cause()
}

/// The storage error a piece call refused with, its piece cause inside.
fn refusal<T>(result: crate::Result<T>) -> crate::Error {
    result.err().expect("a piece call is refused")
}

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

fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// The raw store key a systemstore record of `key` is written under.
fn held(key: Vec<u8>) -> Vec<u8> {
    crate::namespace::Namespace::Systemstore.prefix_key(&key)
}

async fn stored(store: &RegolithStore, hash: PieceHash) -> Vec<u8> {
    let txn = store.new_txn(true).await.unwrap();
    let bytes = txn
        .get(&piece_key(&cid_bytes(&hash)))
        .await
        .unwrap()
        .expect("the piece is stored");
    txn.discard();
    bytes.to_vec()
}

async fn put_raw(store: &RegolithStore, hash: PieceHash, bytes: &[u8]) {
    let mut txn = store.new_txn(false).await.unwrap();
    txn.set(&piece_key(&cid_bytes(&hash)), bytes).await.unwrap();
    txn.commit().await.unwrap();
}

/// Every regolith profile holds a whole piece and its tag; a smaller store is refused.
#[test]
#[mantra_macros::req_test("defra.piece.layout.same_root")]
fn a_store_must_take_one_stored_part() {
    workers::block_on(async {
        for (name, ceiling) in [
            ("embedded", RegolithStoreOptions::embedded()),
            ("wasm", RegolithStoreOptions::wasm()),
            ("server", RegolithStoreOptions::new()),
        ] {
            let max = ceiling.engine.get_max_value_size();
            assert!(
                max >= CAP + TAG_LEN,
                "the {name} profile takes {max} bytes a value, under the {} a stored piece takes",
                CAP + TAG_LEN
            );
            let pieces = PieceStore::new(in_memory_taking(max, name), engine_retry_options(5))
                .expect("a store that takes a part");
            let bytes = value(PART_LEN + 5, 0x1111_2222_3333_4444);
            let hash = pieces.put(&bytes).await.unwrap();
            assert_eq!(pieces.get(hash).await.unwrap().as_deref(), Some(&bytes[..]));
        }

        // The largest value written is a whole piece and its two tag bytes.
        let short = CAP + TAG_LEN - 1;
        let small = PieceStore::new(
            in_memory_taking(short, "small-values"),
            engine_retry_options(5),
        );
        let error = refusal(small);
        assert!(matches!(
            cause(&error),
            PieceError::StoreTooSmall { needed, max } if *needed == CAP + TAG_LEN && *max == short
        ));
        assert_eq!(
            error.to_string(),
            format!(
                "a piece with its tag is {} bytes, over the {short} a store value holds",
                CAP + TAG_LEN
            )
        );
        let pieces = PieceStore::new(
            in_memory_taking(CAP + TAG_LEN, "just-enough"),
            engine_retry_options(5),
        )
        .expect("a store that takes a whole piece and its tag");
        let whole = value(CAP, 0x9999_8888_7777_6666);
        let hash = pieces.put(&whole).await.unwrap();
        assert_eq!(pieces.get(hash).await.unwrap().as_deref(), Some(&whole[..]));
    })
    .unwrap();
}

/// A piece at and either side of the cap round trips, the cap its own length.
#[test]
fn a_piece_below_at_and_above_the_cap_round_trips() {
    workers::block_on(async {
        let pieces = pieces(store());
        for (len, split) in [
            (CAP - 1, false),
            (CAP, false),
            (CAP + 1, true),
            (3 * CAP, true),
        ] {
            let bytes = value(len, 0x2545_f491_4f6c_dd1d ^ len as u64);
            let hash = pieces.put(&bytes).await.unwrap();
            assert_eq!(hash, PieceHash::of(&bytes));
            assert_eq!(pieces.get(hash).await.unwrap().as_deref(), Some(&bytes[..]));
            assert_eq!(pieces.len(hash).await.unwrap(), Some(len as u64));
            assert!(pieces.has(hash).await.unwrap());
            assert_eq!(split, matches!(place(len), Placement::Parts { .. }));
        }
    })
    .unwrap();
}

/// A range read is the same bytes as slicing the whole piece, at every range a
/// random walk names, clamped to the piece.
#[test]
#[mantra_macros::req_test("defra.piece.layout.whole")]
fn a_range_read_is_the_slice_of_the_whole_piece() {
    workers::block_on(async {
        let pieces = pieces(store());
        let bytes = value(3 * CAP + 11, 0x9e37_79b9_7f4a_7c15);
        let hash = pieces.put(&bytes).await.unwrap();

        let mut seed = 0x243f_6a88_85a3_08d3u64;
        for _ in 0..64 {
            let start = (next(&mut seed) as usize) % (bytes.len() + 8);
            let end =
                start + (next(&mut seed) as usize) % (bytes.len() - start.min(bytes.len()) + 8);
            let range = start..end;
            let expected = &bytes[start.min(bytes.len())..end.min(bytes.len())];
            assert_eq!(
                pieces
                    .read_range(hash, range.clone())
                    .await
                    .unwrap()
                    .as_deref(),
                Some(expected),
                "range {range:?}"
            );
        }

        assert_eq!(
            pieces.read_range(hash, 0..0).await.unwrap(),
            Some(Vec::new())
        );
        assert_eq!(
            pieces
                .read_range(hash, bytes.len() - 1..bytes.len() + 1000)
                .await
                .unwrap()
                .as_deref(),
            Some(&bytes[bytes.len() - 1..])
        );
    })
    .unwrap();
}

/// A range read of a piece stored whole slices the value, and a range past its
/// end is empty rather than an error.
#[test]
#[mantra_macros::req_test("defra.piece.layout.whole")]
fn a_range_read_of_a_whole_piece_slices_its_value() {
    workers::block_on(async {
        let pieces = pieces(store());
        let bytes = value(CAP - 2, 0x1357_9bdf_2468_ace0);
        let hash = pieces.put(&bytes).await.unwrap();
        assert_eq!(
            pieces.read_range(hash, 3..CAP - 4).await.unwrap(),
            Some(bytes[3..CAP - 4].to_vec())
        );
        assert_eq!(
            pieces
                .read_range(hash, bytes.len()..bytes.len() + 5)
                .await
                .unwrap(),
            Some(Vec::new())
        );
    })
    .unwrap();
}

/// A part taken out of the store leaves every range clear of it readable.
#[test]
fn a_range_read_reads_only_the_parts_it_reaches() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let bytes = value(3 * CAP + 1, 0x0f1e_2d3c_4b5a_6978);
        let hash = pieces.put(&bytes).await.unwrap();
        let part = 2;
        let key = piece_part_key(&cid_bytes(&hash), part);
        let mut txn = store.new_txn(false).await.unwrap();
        txn.delete(&key).await.unwrap();
        txn.commit().await.unwrap();

        let untouched = 0..PART_LEN + 5;
        assert_eq!(
            pieces.read_range(hash, untouched.clone()).await.unwrap(),
            Some(bytes[untouched].to_vec())
        );
        let reached = part as usize * PART_LEN..part as usize * PART_LEN + 3;
        assert!(matches!(
            cause(&refusal(pieces.read_range(hash, reached).await)),
            PieceError::MissingPart { index, .. } if *index == part
        ));
        assert!(matches!(
            cause(&refusal(pieces.get(hash).await)),
            PieceError::MissingPart { index, .. } if *index == part
        ));
    })
    .unwrap();
}

/// A stored header naming bytes no part holds is refused before a read trusts
/// it, so nothing is allocated for the length it claims.
#[test]
fn a_stored_header_that_names_no_part_is_refused() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));

        let huge = PieceHash::of(b"a header naming four gibibytes");
        put_raw(
            &store,
            huge,
            &Header {
                len: 4 << 30,
                part_len: PART_LEN,
                count: 0,
            }
            .encode(),
        )
        .await;
        let refused = LayoutError::TooBig {
            len: 4 << 30,
            ceiling: pieces::MAX_SIZE_CEILING as usize,
        }
        .to_string();
        assert_eq!(refusal(pieces.get(huge).await).to_string(), refused);
        assert_eq!(refusal(pieces.len(huge).await).to_string(), refused);

        let foreign = PieceHash::of(b"a header of another part length");
        put_raw(
            &store,
            foreign,
            &Header {
                len: 300,
                part_len: 64,
                count: 5,
            }
            .encode(),
        )
        .await;
        assert!(matches!(
            cause(&refusal(pieces.get(foreign).await)),
            PieceError::Layout(LayoutError::PartLen(64))
        ));

        let whole = PieceHash::of(b"a header of a length stored whole");
        put_raw(
            &store,
            whole,
            &Header {
                len: 10,
                part_len: PART_LEN,
                count: 1,
            }
            .encode(),
        )
        .await;
        assert!(matches!(
            cause(&refusal(pieces.get(whole).await)),
            PieceError::Layout(LayoutError::Whole(10))
        ));
    })
    .unwrap();
}

/// One piece key holds one form of the piece's bytes: a header is exactly what
/// the format's layout writes, never something a node chose.
#[test]
#[mantra_macros::req_test("defra.piece.layout.split")]
fn a_split_piece_is_stored_at_the_formats_part_length() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let bytes = value(2 * PART_LEN + 3, 0x0000_0001_0000_0001);
        let hash = pieces.put(&bytes).await.unwrap();
        let stored = stored(&store, hash).await;
        let header = decode_header(&stored).expect("a split piece stores a header");
        assert_eq!(stored, header.encode());
        assert_eq!(header.part_len, PART_LEN);
        assert_eq!(header.len, bytes.len());
        assert_eq!(header.count, 3);
        assert_eq!(pieces.get(hash).await.unwrap().as_deref(), Some(&bytes[..]));
    })
    .unwrap();
}

/// A piece past the longest piece is refused at the put, before anything is
/// written: a caller that is handed a hash is handed a piece a read returns.
#[test]
fn a_piece_over_the_longest_piece_is_refused_at_the_put() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let bytes = vec![0xABu8; MAX_PIECE_LEN + 1];
        let too_big = PieceError::Layout(LayoutError::TooBig {
            len: bytes.len() as u64,
            ceiling: MAX_PIECE_LEN,
        });
        let error = refusal(pieces.put(&bytes).await);
        assert_eq!(error.to_string(), too_big.to_string());
        assert!(
            piece_keys(&store).await.is_empty(),
            "a refused put wrote a key"
        );
        // The length is checked before the bytes are hashed: oversized bytes
        // under a hash that is not theirs are refused for their length, so the
        // refusal costs no more than reading the length.
        let under_wrong_hash = PieceHash::of(b"not these bytes");
        let error = refusal(pieces.put_verified(under_wrong_hash, &bytes).await);
        assert_eq!(error.to_string(), too_big.to_string());
        assert!(
            piece_keys(&store).await.is_empty(),
            "a refused verified put wrote a key"
        );

        let longest = value(MAX_PIECE_LEN, 0xabcd_ef01_2345_6789);
        let hash = pieces.put(&longest).await.unwrap();
        assert_eq!(
            pieces.get(hash).await.unwrap().as_deref(),
            Some(&longest[..]),
            "the longest piece is not a piece its own reader returns"
        );
    })
    .unwrap();
}

/// Bytes offered under a hash that is not theirs are refused, naming both
/// hashes, and nothing is stored under either.
#[test]
fn offering_other_bytes_under_a_hash_is_refused() {
    workers::block_on(async {
        let pieces = pieces(store());
        let bytes = value(CAP + 3, 0x0000_0001_0000_0001);
        let offered = PieceHash::of(b"not these bytes");
        let Err(crate::Error::Piece(failure)) = pieces.put_verified(offered, &bytes).await else {
            panic!("bytes that are not the piece are stored");
        };
        let PieceError::HashMismatch { expected, actual } = failure.cause() else {
            panic!("bytes offered under another hash are refused for their hash");
        };
        assert_eq!(*expected, offered);
        assert_eq!(*actual, PieceHash::of(&bytes));
        assert!(!pieces.has(offered).await.unwrap());
        assert!(!pieces.has(*actual).await.unwrap());

        pieces.put_verified(*actual, &bytes).await.unwrap();
        assert_eq!(
            pieces.get(*actual).await.unwrap().as_deref(),
            Some(&bytes[..])
        );
    })
    .unwrap();
}

/// Putting the same bytes twice writes the same keys with the same bytes.
#[test]
fn a_re_put_writes_the_same_bytes() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let bytes = value(3 * CAP + 5, 0xdead_beef_1234_5678);
        let first = pieces.put(&bytes).await.unwrap();
        let keys = piece_keys(&store).await;
        assert_eq!(keys.len(), 1 + 4);
        let stored = values(&store, &keys).await;
        assert_eq!(pieces.put(&bytes).await.unwrap(), first);
        assert_eq!(piece_keys(&store).await, keys);
        assert_eq!(values(&store, &keys).await, stored);
    })
    .unwrap();
}

/// Bytes under a piece key that are not the piece are refused, naming both
/// hashes, rather than served as the piece.
#[test]
fn bytes_under_a_piece_key_that_are_not_the_piece_are_refused() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let hash = PieceHash::of(b"the piece it is named by");
        let other: &[u8] = b"not these bytes";
        put_raw(&store, hash, &encode_whole(other)).await;

        let Err(crate::Error::Piece(failure)) = pieces.get(hash).await else {
            panic!("bytes that are not the piece are served as the piece");
        };
        let PieceError::NotNamed {
            hash: named,
            actual,
        } = failure.cause()
        else {
            panic!("bytes that are not the piece are refused for their bytes");
        };
        assert_eq!(*named, hash);
        assert_eq!(*actual, PieceHash::of(other));
        assert!(matches!(
            cause(&refusal(pieces.read_range(hash, 0..4).await)),
            PieceError::NotNamed { .. }
        ));
    })
    .unwrap();
}

/// A split piece read whole is checked against its name too, while a window
/// that holds one part returns that part's bytes: a part names no piece.
#[test]
#[mantra_macros::req_test("defra.piece.layout.whole")]
fn a_split_piece_read_whole_is_checked_against_its_name() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let bytes = value(2 * PART_LEN + 7, 0x00ff_00ff_00ff_00ff);
        let hash = pieces.put(&bytes).await.unwrap();
        let other = value(PART_LEN, 0x1234_5678_9abc_def0);
        let mut txn = store.new_txn(false).await.unwrap();
        txn.set(&piece_part_key(&cid_bytes(&hash), 1), &other)
            .await
            .unwrap();
        txn.commit().await.unwrap();

        assert!(matches!(
            cause(&refusal(pieces.get(hash).await)),
            PieceError::NotNamed { .. }
        ));
        assert_eq!(
            pieces.read_range(hash, 0..PART_LEN / 2).await.unwrap(),
            Some(bytes[..PART_LEN / 2].to_vec())
        );
    })
    .unwrap();
}

/// A part that is not the length its header names is refused by the range read
/// as it is by the whole read, so the two agree about one store state: a part
/// shorter than the header names is refused, and so is one longer.
#[test]
fn a_part_of_another_length_is_refused_by_both_reads() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let bytes = value(2 * PART_LEN, 0x0bad_c0de_0bad_c0de);
        let hash = pieces.put(&bytes).await.unwrap();
        let short = vec![0xEEu8; 100];
        let mut txn = store.new_txn(false).await.unwrap();
        txn.set(&piece_part_key(&cid_bytes(&hash), 0), &short)
            .await
            .unwrap();
        txn.commit().await.unwrap();

        for read in [
            pieces.read_range(hash, 0..10).await,
            pieces.read_range(hash, 0..PART_LEN + 1).await,
            pieces.get(hash).await,
        ] {
            let error = read.expect_err("a part of another length is refused");
            assert!(
                matches!(
                    cause(&error),
                    PieceError::ShortPart {
                        index: 0,
                        expected,
                        found,
                        hash: _,
                    }
                        if *expected == PART_LEN && *found == 100
                ),
                "{error:?}"
            );
        }
    })
    .unwrap();
}

/// A last part that holds more bytes than its header names is refused as a
/// truncated one is: the read takes the bytes the header names and never the
/// extra ones, so a part is no place a reader reads past.
#[test]
fn a_part_longer_than_its_header_names_is_refused_by_both_reads() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let last = 10;
        let bytes = value(PART_LEN + last, 0x5a5a_a5a5_5a5a_a5a5);
        let hash = pieces.put(&bytes).await.unwrap();
        let long = vec![0xEEu8; last + 90];
        let mut txn = store.new_txn(false).await.unwrap();
        txn.set(&piece_part_key(&cid_bytes(&hash), 1), &long)
            .await
            .unwrap();
        txn.commit().await.unwrap();

        for read in [
            pieces.read_range(hash, PART_LEN..PART_LEN + last).await,
            pieces.read_range(hash, PART_LEN - 1..PART_LEN + last).await,
            pieces.get(hash).await,
        ] {
            let error = read.expect_err("a part of another length is refused");
            assert!(
                matches!(
                    cause(&error),
                    PieceError::ShortPart {
                        index: 1,
                        expected,
                        found,
                        hash: _,
                    }
                        if *expected == last && *found == long.len()
                ),
                "{error:?}"
            );
        }
    })
    .unwrap();
}

/// The value ceiling is seen through the wrapper the node holds its store in.
#[test]
fn a_capped_store_behind_the_wrapper_is_refused() {
    let short = CAP + TAG_LEN - 1;
    let capped: Arc<dyn Store> = in_memory_taking(short, "dyn-small-values");
    let error = refusal(PieceStore::new(
        Arc::new(DynStore::new(capped)),
        engine_retry_options(5),
    ));
    assert!(matches!(
        cause(&error),
        PieceError::StoreTooSmall { needed, max } if *needed == CAP + TAG_LEN && *max == short
    ));

    let enough: Arc<dyn Store> = in_memory_taking(CAP + TAG_LEN, "dyn-just-enough");
    PieceStore::new(Arc::new(DynStore::new(enough)), engine_retry_options(5))
        .expect("a store that takes a whole piece and its tag");
}

/// A store one byte under a whole piece and its tag is refused, naming the
/// bytes it actually needs.
#[test]
#[mantra_macros::req_test("defra.piece.layout.same_root")]
fn a_store_one_byte_under_a_stored_piece_is_refused_naming_what_it_needs() {
    let short = CAP + TAG_LEN - 1;
    let error = refusal(PieceStore::new(
        in_memory_taking(short, "one-byte-under"),
        engine_retry_options(5),
    ));
    assert_eq!(
        error.to_string(),
        format!(
            "a piece with its tag is {} bytes, over the {short} a store value holds",
            CAP + TAG_LEN
        )
    );
    assert!(matches!(
        cause(&error),
        PieceError::StoreTooSmall { needed, max } if *needed == CAP + TAG_LEN && *max == short
    ));
}

/// A piece the store holds is not written again: the second put commits a
/// transaction that writes no key at all.
#[test]
fn a_re_put_writes_nothing() {
    workers::block_on(async {
        let statistics = Arc::new(Statistics::new());
        let mut options = RegolithStoreOptions::memory();
        options.engine = options.engine.statistics(Some(Arc::clone(&statistics)));
        let store = Arc::new(
            RegolithStore::open_with_options("re-put-statistics", options)
                .expect("a store in memory"),
        );
        let pieces = pieces(Arc::clone(&store));
        let bytes = value(3 * CAP + 5, 0xfeed_face_dead_beef);
        let first = pieces.put(&bytes).await.unwrap();
        let written = statistics.get_ticker(Ticker::KeysWritten);
        assert!(written > 0, "the first put wrote no key");

        assert_eq!(pieces.put(&bytes).await.unwrap(), first);
        assert_eq!(
            statistics.get_ticker(Ticker::KeysWritten),
            written,
            "a re-put of a stored piece wrote its keys again"
        );
    })
    .unwrap();
}

/// A re-put writes no key the store holds, so it leaves damage where it is:
/// a whole piece or a part holding other bytes stays refused by every read
/// that would serve them. A part the store no longer holds is written back, so
/// a header naming a part never leaves that part missing.
#[test]
fn a_re_put_leaves_damage_and_writes_back_a_missing_part() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));

        // A whole piece whose stored bytes are other bytes.
        let small = value(64, 0x1111_2222_3333_4444);
        let small_hash = pieces.put(&small).await.unwrap();
        let other = value(64, 0x9999_8888_7777_6666);
        put_raw(&store, small_hash, &encode_whole(&other)).await;
        assert_eq!(pieces.put(&small).await.unwrap(), small_hash);
        assert_eq!(
            stored(&store, small_hash).await,
            encode_whole(&other),
            "the re-put wrote over the damaged whole piece"
        );
        assert!(matches!(
            cause(&refusal(pieces.get(small_hash).await)),
            PieceError::NotNamed { hash, .. } if *hash == small_hash
        ));

        // A part holding other bytes of the length its header names.
        let bytes = value(2 * PART_LEN + 11, 0x5eed_0fca_fe00_0001);
        let hash = pieces.put(&bytes).await.unwrap();
        let cid = cid_bytes(&hash);
        let other_part = value(PART_LEN, 0x0000_0000_0000_0001);
        let mut txn = store.new_txn(false).await.unwrap();
        txn.set(&piece_part_key(&cid, 0), &other_part)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        assert_eq!(pieces.put(&bytes).await.unwrap(), hash);
        let txn = store.new_txn(true).await.unwrap();
        let kept = txn.get(&piece_part_key(&cid, 0)).await.unwrap().unwrap();
        txn.discard();
        assert_eq!(
            kept.as_ref(),
            other_part.as_slice(),
            "the re-put wrote over the damaged part"
        );
        assert!(matches!(
            cause(&refusal(pieces.get(hash).await)),
            PieceError::NotNamed { hash: named, .. } if *named == hash
        ));

        // A part the store no longer holds.
        let mut txn = store.new_txn(false).await.unwrap();
        txn.delete(&piece_part_key(&cid, 2)).await.unwrap();
        txn.commit().await.unwrap();
        assert!(matches!(
            cause(&refusal(pieces.get(hash).await)),
            PieceError::MissingPart { hash: named, index: 2 } if *named == hash
        ));
        assert_eq!(pieces.put(&bytes).await.unwrap(), hash);
        let txn = store.new_txn(true).await.unwrap();
        let back = txn.get(&piece_part_key(&cid, 2)).await.unwrap();
        txn.discard();
        assert_eq!(
            back.as_ref().map(|bytes| bytes.to_vec()),
            Some(bytes[2 * PART_LEN..].to_vec()),
            "the re-put left the missing part missing"
        );
    })
    .unwrap();
}

/// A store that lets a second committer put the same piece while one put is
/// under way: the engine attempt reads every key as absent and stages its
/// writes, then the same piece is put and committed by another path, then the
/// attempt's own commit lands.
struct RacingStore {
    inner: Arc<RegolithStore>,
    competitor: Arc<PieceStore>,
    bytes: Vec<u8>,
    armed: Arc<AtomicBool>,
    attempts: Arc<AtomicUsize>,
}

impl crate::corekv::private::Sealed for RacingStore {}

#[async_trait::async_trait]
impl Store for RacingStore {
    fn crdts(&self) -> &crdt::Crdts {
        self.inner.crdts()
    }

    fn max_value_size(&self) -> Option<usize> {
        self.inner.max_value_size()
    }

    fn transaction_stats_handle(&self) -> Option<crate::backends::TransactionStatsHandle> {
        self.inner.transaction_stats_handle()
    }

    async fn allocate(
        &self,
        key: &[u8],
        count: u64,
    ) -> crate::corekv::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> crate::corekv::Result<Box<dyn crate::corekv::Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: crate::corekv::RetryOptions,
        attempt: crate::corekv::RetryAttempt,
    ) -> Result<crate::corekv::RetryAttemptValue, crate::corekv::RetryAttemptError> {
        let attempt = Box::new(RacedAttempt {
            inner: attempt,
            competitor: Arc::clone(&self.competitor),
            bytes: self.bytes.clone(),
            armed: Arc::clone(&self.armed),
            attempts: Arc::clone(&self.attempts),
        });
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> crate::corekv::Result<()> {
        self.inner.close().await
    }
}

/// One engine attempt of the put, with another path putting the same piece
/// between the attempt's reads and its commit.
struct RacedAttempt {
    inner: crate::corekv::RetryAttempt,
    competitor: Arc<PieceStore>,
    bytes: Vec<u8>,
    armed: Arc<AtomicBool>,
    attempts: Arc<AtomicUsize>,
}

impl crate::corekv::RetryAttemptFn for RacedAttempt {
    fn run<'a>(
        &'a mut self,
        txn: &'a mut dyn crate::corekv::RetryTxn,
    ) -> crate::corekv::RetryAttemptFuture<'a> {
        Box::pin(async move {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            let output = self.inner.run(txn).await?;
            if self.armed.swap(false, Ordering::SeqCst) {
                self.competitor.put(&self.bytes).await.map_err(|error| {
                    crate::corekv::RetryAttemptError::Storage(crate::corekv::Error::Other(
                        error.to_string(),
                    ))
                })?;
            }
            Ok(output)
        })
    }
}

/// Two puts of one split piece run at once: the second commits while the first
/// is still holding the keys it read as absent. A part key is content
/// addressed like the piece key, so the first put commits too and both calls
/// return the same hash with one attempt each, with no re-run to spend.
#[test]
#[mantra_macros::req_test("defra.piece.layout.split")]
fn two_puts_of_one_split_piece_both_commit() {
    workers::block_on(async {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let competitor = Arc::new(pieces(Arc::clone(&inner)));
        let bytes = value(2 * PART_LEN + 7, 0x1234_5678_9abc_def0);
        let racing = Arc::new(RacingStore {
            inner,
            competitor,
            bytes: bytes.clone(),
            armed: Arc::new(AtomicBool::new(true)),
            attempts: Arc::new(AtomicUsize::new(0)),
        });
        // No re-run is left to spend: a conflict on a part key would fail the
        // put rather than settle it.
        let pieces = PieceStore::new(Arc::clone(&racing), engine_retry_options(0)).unwrap();

        let hash = pieces.put(&bytes).await.unwrap();

        assert_eq!(hash, PieceHash::of(&bytes));
        assert_eq!(racing.attempts.load(Ordering::SeqCst), 1);
        assert_eq!(
            pieces.get(hash).await.unwrap().as_deref(),
            Some(bytes.as_slice())
        );
    })
    .unwrap();
}

/// A list round-trips by its root when it is cut with the default sizes.
#[test]
fn a_list_round_trips_by_its_root() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let bytes = value(200 * 1024, 0x1122_3344);
        let mut writer = PieceWriter::with_sizes(PieceSizes::DEFAULT, Vec::new()).unwrap();
        writer.write(&bytes).unwrap();
        let (_, root, list, held) = writer.finish_with_sink().unwrap();
        for piece in &held {
            pieces.put(piece.bytes()).await.unwrap();
        }
        assert_eq!(pieces.put_list(&list).await.unwrap(), root);
        let read = pieces.get_list(root).await.unwrap().expect("a stored list");
        assert_eq!(read, list);
        assert_eq!(read.entries(), list.entries());
        let key = list_key(&list.root_cid().to_bytes());
        let txn = store.new_txn(true).await.unwrap();
        assert_eq!(
            txn.get(&key).await.unwrap().as_deref(),
            Some(list.encode().as_slice())
        );
        txn.discard();
        // A re-put writes nothing: the key is already there.
        assert_eq!(pieces.put_list(&list).await.unwrap(), root);
    })
    .unwrap();
}

/// A value over the bytes one commit carries, and one whose pieces repeat.
#[test]
fn a_cut_value_and_its_list_are_stored_together() {
    workers::block_on(async {
        let statistics = Arc::new(Statistics::new());
        let mut options = RegolithStoreOptions::memory();
        options.engine = options.engine.statistics(Some(Arc::clone(&statistics)));
        let store = Arc::new(
            RegolithStore::open_with_options("cut-statistics", options).expect("a store in memory"),
        );
        let pieces = pieces(Arc::clone(&store));
        for bytes in [value(3 * COMMIT_BYTES + 5, 7), vec![0; 3 * COMMIT_BYTES]] {
            let mut writer = PieceWriter::with_sizes(PieceSizes::DEFAULT, Vec::new()).unwrap();
            writer.write(&bytes).unwrap();
            let (_, root, list, cut) = writer.finish_with_sink().unwrap();
            assert!(cut.len() > 1);

            assert_eq!(pieces.put_cut(&cut, &list).await.unwrap(), root);

            assert_eq!(pieces.get_list(root).await.unwrap(), Some(list.clone()));
            for piece in &cut {
                let held = pieces.get(piece.hash()).await.unwrap();
                assert_eq!(held.as_deref(), Some(piece.bytes()));
            }
            let written = statistics.get_ticker(Ticker::KeysWritten);
            pieces.put_cut(&cut, &list).await.unwrap();
            assert_eq!(
                statistics.get_ticker(Ticker::KeysWritten),
                written,
                "a value stored again wrote its keys again"
            );
        }
    })
    .unwrap();
}

/// A list the store never held is not there, and a list key whose bytes are
/// not the list it names, or not a list, is refused.
#[test]
fn a_missing_or_altered_list_is_refused() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let bytes = value(700 * 1024, 0x2233_4455);
        let mut writer = PieceWriter::with_sizes(PieceSizes::DEFAULT, Vec::new()).unwrap();
        writer.write(&bytes).unwrap();
        let (_, root, _, _) = writer.finish_with_sink().unwrap();
        let other = {
            let mut writer = PieceWriter::with_sizes(PieceSizes::DEFAULT, Vec::new()).unwrap();
            writer.write(&value(150 * 1024, 0x3344_5566)).unwrap();
            writer.finish_with_sink().unwrap().2
        };
        assert_eq!(pieces.get_list(root).await.unwrap(), None);
        let root_key = list_key(&root.to_cid().to_bytes());
        for bad in [other.encode(), b"not a list".to_vec()] {
            let mut txn = store.new_txn(false).await.unwrap();
            txn.set(&root_key, &bad).await.unwrap();
            txn.commit().await.unwrap();
            let err = refusal(pieces.get_list(root).await);
            assert!(
                matches!(
                    cause(&err),
                    PieceError::List { .. } | PieceError::ListRoot { .. }
                ),
                "{err}"
            );
            let mut txn = store.new_txn(false).await.unwrap();
            txn.delete(&root_key).await.unwrap();
            txn.commit().await.unwrap();
        }
    })
    .unwrap();
}

/// A piece fetched for a document lands with the record of that document, and
/// bytes that are not the piece they are offered as store neither.
#[test]
fn a_fetched_piece_and_its_record_are_stored_together() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let bytes = value(CAP + 17, 0x0102_0304);
        let hash = PieceHash::of(&bytes);
        let root = ListRoot::of(b"a list root");
        let doc = "bae-doc";

        pieces.put_piece_for(doc, root, hash, &bytes).await.unwrap();
        assert_eq!(pieces.get(hash).await.unwrap().as_deref(), Some(&bytes[..]));
        let key = held(PieceHeldKey::piece(
            &root.to_cid().to_string(),
            doc,
            &hash.to_cid().to_string(),
        ));
        let txn = store.new_txn(true).await.unwrap();
        let recorded = txn.get(&key).await.unwrap();
        txn.discard();
        assert_eq!(recorded.as_deref(), Some(&[][..]));

        let other = value(CAP + 5, 0x0506_0708);
        let offered = PieceHash::of(b"not these bytes");
        let err = refusal(pieces.put_piece_for(doc, root, offered, &other).await);
        assert!(matches!(cause(&err), PieceError::HashMismatch { .. }));
        assert!(!pieces.has(offered).await.unwrap());
        assert!(!pieces.has(PieceHash::of(&other)).await.unwrap());
        let txn = store.new_txn(true).await.unwrap();
        let recorded = txn
            .get(&held(PieceHeldKey::piece(
                &root.to_cid().to_string(),
                doc,
                &offered.to_cid().to_string(),
            )))
            .await
            .unwrap();
        txn.discard();
        assert!(recorded.is_none());
    })
    .unwrap();
}

/// An uploaded value's list lands with the uploader's record and no other
/// uploader's, naming the list's root.
#[test]
fn an_uploaded_list_and_its_record_are_stored_together() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let bytes = value(4096, 0x0a0b_0c0d);
        let hash = PieceHash::of(&bytes);
        let mut list = PieceList::with_spec(Default::default());
        list.push(hash, bytes.len() as u32).unwrap();
        let id = ValueId::of(&bytes);
        let uploader = "did:key:z6Mk";

        let root = pieces
            .put_cut_uploaded(uploader, id, &[], &list)
            .await
            .unwrap();
        assert_eq!(pieces.require_list(root).await.unwrap().root(), root);
        let key = held(BlobUploadKey::bytes_for(&id.to_cid().to_string(), uploader));
        let other_key = held(BlobUploadKey::bytes_for(
            &id.to_cid().to_string(),
            "did:key:zOther",
        ));
        let txn = store.new_txn(true).await.unwrap();
        let recorded = txn.get(&key).await.unwrap();
        let other = txn.get(&other_key).await.unwrap();
        txn.discard();
        assert_eq!(recorded.as_deref(), Some(&root.to_cid().to_bytes()[..]));
        assert!(other.is_none());
    })
    .unwrap();
}

/// A piece that stands twice in a list is asked for once.
#[test]
fn unfetched_names_each_missing_piece_once() {
    workers::block_on(async {
        let pieces = pieces(store());
        let twice = value(4096, 0x1111_2222);
        let other = value(2048, 0x3333_4444);
        let twice_hash = PieceHash::of(&twice);
        let other_hash = PieceHash::of(&other);
        let mut list = PieceList::with_spec(Default::default());
        list.push(twice_hash, twice.len() as u32).unwrap();
        list.push(twice_hash, twice.len() as u32).unwrap();
        list.push(other_hash, other.len() as u32).unwrap();
        let root = pieces.put_list(&list).await.unwrap();
        let whole = 0..list.total_len();
        let doc = "bae-doc";

        assert_eq!(
            pieces
                .unfetched(doc, &list, std::slice::from_ref(&whole))
                .await
                .unwrap(),
            vec![0, 2]
        );
        pieces
            .put_piece_for(doc, root, twice_hash, &twice)
            .await
            .unwrap();
        assert_eq!(
            pieces
                .unfetched(doc, &list, std::slice::from_ref(&whole))
                .await
                .unwrap(),
            vec![2]
        );
    })
    .unwrap();
}

/// A piece the store never held has no bytes, no length, and is not there.
#[test]
fn a_missing_piece_is_not_there() {
    workers::block_on(async {
        let pieces = pieces(store());
        let hash = PieceHash::of(b"never stored");
        assert!(!pieces.has(hash).await.unwrap());
        assert_eq!(pieces.len(hash).await.unwrap(), None);
        assert_eq!(pieces.get(hash).await.unwrap(), None);
        assert_eq!(pieces.read_range(hash, 0..4).await.unwrap(), None);
    })
    .unwrap();
}

/// A small piece is stored under the tag a reader other than this store
/// decodes, so a piece's stored bytes are the format's and nobody else's.
#[test]
fn a_small_piece_is_stored_whole() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let bytes = value(5, 0x5555_5555_5555_5555);
        let hash = pieces.put(&bytes).await.unwrap();
        assert_eq!(stored(&store, hash).await, encode_whole(&bytes));
    })
    .unwrap();
}

async fn piece_keys(store: &RegolithStore) -> Vec<Vec<u8>> {
    let txn = store.new_txn(true).await.unwrap();
    let mut scan = txn
        .iterator(IterOptions::new().with_prefix(b"f".to_vec()))
        .await
        .unwrap();
    let mut keys = Vec::new();
    while let Some(pair) = scan.next().await.unwrap() {
        keys.push(pair.key.to_vec());
    }
    scan.close().await.unwrap();
    txn.discard();
    keys
}

async fn values(store: &RegolithStore, keys: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let txn = store.new_txn(true).await.unwrap();
    let mut values = Vec::with_capacity(keys.len());
    for key in keys {
        values.push(
            txn.get(key)
                .await
                .unwrap()
                .expect("a key it listed")
                .to_vec(),
        );
    }
    txn.discard();
    values
}

#[test]
fn a_seal_key_round_trips_under_its_root_and_key_id() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let root = ListRoot::of(b"a sealed value");
        let key = defra_core::PieceKey::new([0x5a; 32]);
        let seal = defra_core::SealRef {
            root,
            key: key.id(),
        };
        assert_eq!(pieces.seal(seal).await.unwrap(), None);
        pieces.put_seal(root, &key).await.unwrap();
        assert_eq!(pieces.seal(seal).await.unwrap(), Some(key.clone()));
        let txn = store.new_txn(true).await.unwrap();
        let raw = txn
            .get(&seal_key(&root.to_cid().to_bytes(), key.id().as_bytes()))
            .await
            .unwrap()
            .expect("the key is stored");
        txn.discard();
        let raw: &[u8] = &raw;
        assert_eq!(raw, key.as_bytes());
        assert_eq!(
            pieces
                .seal(defra_core::SealRef {
                    root: ListRoot::of(b"another"),
                    key: key.id(),
                })
                .await
                .unwrap(),
            None
        );
    })
    .unwrap();
}

#[test]
fn two_keys_for_one_root_are_both_kept_and_read_by_their_own_ref() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let root = ListRoot::of(b"a shared root");
        let first = defra_core::PieceKey::new([0x11; 32]);
        let second = defra_core::PieceKey::new([0x22; 32]);
        pieces.put_seal(root, &first).await.unwrap();
        pieces.put_seal(root, &second).await.unwrap();
        assert_eq!(
            pieces
                .seal(defra_core::SealRef {
                    root,
                    key: first.id(),
                })
                .await
                .unwrap(),
            Some(first.clone())
        );
        assert_eq!(
            pieces
                .seal(defra_core::SealRef {
                    root,
                    key: second.id(),
                })
                .await
                .unwrap(),
            Some(second.clone())
        );
        let other = defra_core::PieceKey::new([0x33; 32]);
        assert_eq!(
            pieces
                .seal(defra_core::SealRef {
                    root,
                    key: other.id(),
                })
                .await
                .unwrap(),
            None
        );
    })
    .unwrap();
}

#[test]
fn a_seal_key_of_another_length_is_refused() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let root = ListRoot::of(b"a sealed value");
        let key = defra_core::PieceKey::new([0x5a; 32]);
        let mut txn = store.new_txn(false).await.unwrap();
        txn.set(
            &seal_key(&root.to_cid().to_bytes(), key.id().as_bytes()),
            b"short",
        )
        .await
        .unwrap();
        txn.commit().await.unwrap();
        assert!(matches!(
            pieces
                .seal(defra_core::SealRef {
                    root,
                    key: key.id(),
                })
                .await,
            Err(crate::Error::Piece(_))
        ));
    })
    .unwrap();
}

#[test]
fn a_stored_key_whose_id_is_not_the_one_asked_for_is_refused() {
    workers::block_on(async {
        let store = store();
        let pieces = pieces(Arc::clone(&store));
        let root = ListRoot::of(b"a sealed value");
        let asked = defra_core::PieceKey::new([0x5a; 32]);
        let stored = defra_core::PieceKey::new([0x6b; 32]);
        let mut txn = store.new_txn(false).await.unwrap();
        txn.set(
            &seal_key(&root.to_cid().to_bytes(), asked.id().as_bytes()),
            stored.as_bytes(),
        )
        .await
        .unwrap();
        txn.commit().await.unwrap();
        assert!(matches!(
            pieces
                .seal(defra_core::SealRef {
                    root,
                    key: asked.id(),
                })
                .await,
            Err(crate::Error::Piece(_))
        ));
    })
    .unwrap();
}

/// The records whose key starts with `prefix`, as text after it.
async fn records(store: &RegolithStore, prefix: Vec<u8>) -> Vec<String> {
    let prefix = held(prefix);
    let txn = store.new_txn(true).await.unwrap();
    let mut iter = txn
        .iterator(IterOptions::new().with_prefix(prefix.clone()))
        .await
        .unwrap();
    let mut found = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        found.push(String::from_utf8(pair.key[prefix.len()..].to_vec()).unwrap());
    }
    iter.close().await.unwrap();
    txn.discard();
    found
}

fn cut_of(bytes: &[u8]) -> (Vec<pieces::Piece>, PieceList) {
    let mut writer =
        PieceWriter::with_sizes(PieceSizes::new(4096, 4096, 4096).unwrap(), Vec::new()).unwrap();
    writer.write(bytes).unwrap();
    let (_, _, list, cut) = writer.finish_with_sink().unwrap();
    (cut, list)
}

#[test]
fn a_writer_holds_the_pieces_it_finds_already_stored() {
    workers::block_on(async {
        let store = store();
        let all = pieces(store.clone());
        let (cut, list) = cut_of(&value(8192, 7));
        all.put_cut(&cut, &list).await.unwrap();
        let writer = all.for_writer();

        writer.put_cut(&cut, &list).await.unwrap();

        let targets = cut.iter().map(|piece| piece.hash().to_cid());
        for target in targets.chain([list.root_cid()]) {
            let holds = records(&store, PieceUseKey::holds_of(&target.to_string())).await;
            assert_eq!(holds.len(), 1, "holds on {target}");
            assert!(all.writers().runs(&holds[0]));
        }
    })
    .unwrap();
}

#[test]
fn a_writer_runs_until_its_last_hold_is_dropped() {
    workers::block_on(async {
        let store = store();
        let all = pieces(store.clone());
        let (cut, list) = cut_of(&value(4096, 9));
        let writer = all.for_writer();
        writer.put_cut(&cut, &list).await.unwrap();
        let holds = records(&store, PieceUseKey::holds_of(&list.root_cid().to_string())).await;
        let kept = writer.hold();

        drop(writer);
        assert!(all.writers().runs(&holds[0]));

        drop(kept);
        assert!(!all.writers().runs(&holds[0]));
    })
    .unwrap();
}

#[test]
fn a_list_records_each_piece_it_names() {
    workers::block_on(async {
        let store = store();
        let (cut, list) = cut_of(&value(8192, 11));

        pieces(store.clone()).put_cut(&cut, &list).await.unwrap();

        for piece in &cut {
            let lists = records(
                &store,
                PieceUseKey::lists_of(&piece.hash().to_cid().to_string()),
            )
            .await;
            assert_eq!(lists, [list.root_cid().to_string()]);
        }
    })
    .unwrap();
}
