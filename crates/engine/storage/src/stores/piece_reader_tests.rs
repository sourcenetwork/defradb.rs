//! The seekable value reader over a real in-memory engine: a read that
//! crosses a piece boundary, a seek then read, a seek past the end and a seek
//! back to the start.

use std::sync::Arc;

use pieces::{CutSpec, PieceCutter, PieceList, PieceSizes};

use super::ValueReader;
use crate::backends::RegolithStore;
use crate::corekv::engine_retry_options;
use crate::stores::piece_range::ValueRange;
use crate::stores::piece_store::PieceStore;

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

async fn stored_range(bytes: &[u8]) -> ValueRange {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let pieces = PieceStore::new(store, engine_retry_options(5)).unwrap();
    let sizes = PieceSizes::new(4096, 4096, 8192).unwrap();
    let cut = PieceCutter::cut(bytes, sizes);
    for piece in &cut {
        pieces.put(piece.bytes()).await.unwrap();
    }
    let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut).unwrap();
    ValueRange::new(pieces, list)
}

#[test]
#[mantra_macros::req_test("defra.blob.range.reader")]
fn a_seek_then_read_answers_the_bytes_at_the_seek() {
    workers::block_on(async {
        let bytes = value(500_000, 0xcccc_dddd_eeee_ffff);
        let range = stored_range(&bytes).await;
        let mut reader = ValueReader::new(&range);
        assert_eq!(reader.size(), bytes.len() as u64);
        assert_eq!(reader.position(), 0);

        reader.seek(123_456);
        assert_eq!(reader.position(), 123_456);
        let mut buf = vec![0u8; 10_000];
        let read = reader.read(&mut buf).await.unwrap();
        assert_eq!(read, 10_000);
        assert_eq!(buf, bytes[123_456..133_456]);
        assert_eq!(reader.position(), 133_456);

        // a read that crosses the next piece boundary comes back in order
        let boundary = PieceCutter::cut(&bytes, PieceSizes::new(4096, 4096, 8192).unwrap())
            .first()
            .unwrap()
            .len() as u64;
        reader.seek(boundary - 100);
        let mut across = vec![0u8; 300];
        let read = reader.read(&mut across).await.unwrap();
        assert_eq!(read, 300);
        assert_eq!(
            across,
            bytes[boundary as usize - 100..boundary as usize + 200]
        );

        // a seek back to zero answers the value's first bytes
        reader.seek(0);
        let mut head = vec![0u8; 64];
        assert_eq!(reader.read(&mut head).await.unwrap(), 64);
        assert_eq!(head, bytes[..64]);

        // a read at or past the end answers no bytes; seek may pass the end
        reader.seek(bytes.len() as u64);
        assert_eq!(reader.read(&mut head).await.unwrap(), 0);
        reader.seek(bytes.len() as u64 + 100);
        assert_eq!(reader.read(&mut head).await.unwrap(), 0);
        assert_eq!(reader.position(), bytes.len() as u64 + 100);

        // a short read stops at the value's end
        reader.seek(bytes.len() as u64 - 10);
        let mut tail = vec![0u8; 100];
        assert_eq!(reader.read(&mut tail).await.unwrap(), 10);
        assert_eq!(&tail[..10], &bytes[bytes.len() - 10..]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.range.reader")]
fn a_reader_surfaces_a_missing_piece() {
    workers::block_on(async {
        let bytes = value(200_000, 0x0123_4567_89ab_cdef);
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let pieces = PieceStore::new(Arc::clone(&store), engine_retry_options(5)).unwrap();
        let sizes = PieceSizes::new(4096, 4096, 8192).unwrap();
        let cut = PieceCutter::cut(&bytes, sizes);
        assert!(cut.len() >= 2);
        pieces.put(cut[0].bytes()).await.unwrap();
        let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut).unwrap();
        let range = ValueRange::new(pieces, list);
        let mut reader = ValueReader::new(&range);
        reader.seek(cut[1].offset());
        let mut buf = vec![0u8; 16];
        let error = reader.read(&mut buf).await.unwrap_err();
        let crate::Error::Range(failure) = error else {
            panic!("a range read refusal keeps its range cause");
        };
        let crate::stores::piece_range::RangeError::MissingPiece { index, hash } = failure.cause()
        else {
            panic!("a missing piece is named");
        };
        assert_eq!(*index, 1);
        assert_eq!(*hash, cut[1].hash());
    })
    .unwrap();
}
