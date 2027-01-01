//! Pieces in regolith, one ContentAddressed key per piece (`piece_keys`).
//!
//! A piece's key is its own bytes' hash, so `piece_layout` fixes where each of
//! its bytes lands: a node's settings never reach a piece's stored bytes.
//!
//! A read that returns the whole piece checks it against the hash it is named
//! by, so bytes under a piece key that are not the piece are refused rather
//! than served. A range read of a split piece holds only the parts its window
//! reaches, which name no piece on their own, so it trusts those parts' lengths
//! and the whole piece is checked when it is read whole.

use std::ops::Range;
use std::sync::Arc;

use pieces::PieceHash;
use thiserror::Error;

use crate::corekv::{
    transact, PieceFailure, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryOptions,
    RetryTxn, Store, Txn,
};
use crate::dyn_store::DynStore;
use crate::stores::piece_keys::{piece_key, piece_part_key};
use crate::stores::piece_layout::{
    cid_bytes, decode_header, decode_whole, encode_whole, place, LayoutError, Placement, CAP,
    MAX_PIECE_LEN, TAG_LEN,
};

/// What a piece read or write is refused for.
#[derive(Debug, Error)]
pub enum PieceError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] crate::corekv::Error),
    /// The bytes' hash is not the name they were offered under.
    #[error("piece {expected} was offered bytes whose BLAKE3 is {actual}")]
    HashMismatch {
        /// The hash the bytes were offered under.
        expected: PieceHash,
        /// The hash of the bytes offered.
        actual: PieceHash,
    },
    /// A stored piece's bytes are not the layout this format writes.
    #[error(transparent)]
    Layout(#[from] LayoutError),
    /// A part the piece's header names is not stored.
    #[error("piece {hash} is missing part {index}")]
    MissingPart {
        /// The piece the header names.
        hash: PieceHash,
        /// The part with no stored value.
        index: u32,
    },
    /// The store accepts smaller values than a whole piece with its tag needs.
    #[error("a piece with its tag is {needed} bytes, over the {max} a store value holds")]
    StoreTooSmall {
        /// The bytes a whole piece and its tag take.
        needed: usize,
        /// The bytes one value of the store takes.
        max: usize,
    },
    /// A part is not the length the piece's header names for it.
    #[error(
        "part {index} of piece {hash} holds {found} bytes, not the {expected} its header names"
    )]
    ShortPart {
        /// The piece the header names.
        hash: PieceHash,
        /// The part read.
        index: u32,
        /// The bytes the part's length in the header names.
        expected: usize,
        /// The bytes the part holds.
        found: usize,
    },
    /// The bytes stored under a piece key are not the piece it names.
    #[error("piece {hash} holds bytes whose BLAKE3 is {actual}")]
    NotNamed {
        /// The piece the bytes were read as.
        hash: PieceHash,
        /// The hash of the bytes stored.
        actual: PieceHash,
    },
}

/// The result of a private piece read or write, refused with its own cause.
type PieceResult<T> = std::result::Result<T, PieceError>;

impl From<PieceError> for crate::Error {
    fn from(error: PieceError) -> Self {
        match error {
            // A store failure is the storage crate's own, so it stays unwrapped.
            PieceError::Store(error) => error,
            error => {
                let facts = (std::mem::discriminant(&error), error.to_string());
                Self::Piece(Arc::new(PieceFailure::new(error, facts)))
            }
        }
    }
}

/// Pieces of a value over a regolith store.
pub struct PieceStore {
    store: DynStore,
    retry: RetryOptions,
}

impl PieceStore {
    /// Pieces in `store`, refused when a value cannot hold a whole piece and its tag.
    pub fn new<S>(store: Arc<S>, retry: RetryOptions) -> crate::Result<Self>
    where
        S: Store + 'static,
    {
        let store = DynStore::from_arc(store);
        if let Some(max) = store.max_value_size() {
            if max < CAP + TAG_LEN {
                return Err(PieceError::StoreTooSmall {
                    needed: CAP + TAG_LEN,
                    max,
                }
                .into());
            }
        }
        Ok(Self { store, retry })
    }

    /// Stores `bytes` under their BLAKE3 hash and returns it.
    ///
    /// A key the store already holds is skipped, so this is idempotent: putting
    /// a piece the store has writes nothing, and a re-put of a split piece
    /// writes back only a part the store lacks. That skip looks at presence, not
    /// at what the key holds, so a re-put does not repair a damaged store: bytes
    /// under a piece key that are not the piece, and a part holding other bytes
    /// or of another length, stay as they are, and the hash returned is one that
    /// reads still refuse.
    pub async fn put(&self, bytes: &[u8]) -> crate::Result<PieceHash> {
        bound(bytes.len())?;
        let hash = PieceHash::of(bytes);
        self.write(hash, bytes).await?;
        Ok(hash)
    }

    /// Stores `bytes`, which must be the piece `hash` names.
    ///
    /// Like [`Self::put`], a key the store already holds is skipped and a part
    /// it lacks is written, so a damaged value is left as it is.
    pub async fn put_verified(&self, hash: PieceHash, bytes: &[u8]) -> crate::Result<()> {
        bound(bytes.len())?;
        let actual = PieceHash::of(bytes);
        if actual != hash {
            return Err(PieceError::HashMismatch {
                expected: hash,
                actual,
            }
            .into());
        }
        self.write(hash, bytes).await?;
        Ok(())
    }

    /// Whether the piece `hash` names is stored.
    pub async fn has(&self, hash: PieceHash) -> crate::Result<bool> {
        let txn = self.store.new_txn(true).await?;
        let has = txn.has(&piece_key(&cid_bytes(&hash))).await;
        txn.discard();
        has
    }

    /// The bytes the piece `hash` names holds, or `None` when it is not stored.
    pub async fn len(&self, hash: PieceHash) -> crate::Result<Option<u64>> {
        let txn = self.store.new_txn(true).await?;
        let stored = txn.get(&piece_key(&cid_bytes(&hash))).await;
        txn.discard();
        let Some(stored) = stored? else {
            return Ok(None);
        };
        let len = match decode_header(&stored) {
            Ok(header) => header.len,
            Err(LayoutError::NotHeader) => decode_whole(&stored).map_err(PieceError::Layout)?.len(),
            Err(error) => return Err(PieceError::Layout(error).into()),
        };
        Ok(Some(len as u64))
    }

    /// The whole piece `hash` names, or `None` when it is not stored.
    pub async fn get(&self, hash: PieceHash) -> crate::Result<Option<Vec<u8>>> {
        self.read(hash, None).await.map_err(crate::Error::from)
    }

    /// The piece `hash` names over `range`, or `None` when it is not stored; only
    /// the parts the range reaches are read, and `range` is clamped to the piece.
    pub async fn read_range(
        &self,
        hash: PieceHash,
        range: Range<usize>,
    ) -> crate::Result<Option<Vec<u8>>> {
        self.read(hash, Some(range))
            .await
            .map_err(crate::Error::from)
    }

    async fn write(&self, hash: PieceHash, bytes: &[u8]) -> PieceResult<()> {
        let attempt = Box::new(PutPiece {
            cid: cid_bytes(&hash),
            bytes: bytes.to_vec(),
            placement: place(bytes.len()),
        });
        transact::<_, ()>(&self.store, self.retry, None, attempt)
            .await
            .map_err(|error| PieceError::Store(error.into_storage()))
    }

    /// The piece `hash` names over `range`, or all of it, on one snapshot.
    async fn read(
        &self,
        hash: PieceHash,
        range: Option<Range<usize>>,
    ) -> PieceResult<Option<Vec<u8>>> {
        let txn = self.store.new_txn(true).await?;
        let read = read_in(&*txn, hash, range.as_ref()).await;
        txn.discard();
        read
    }
}

/// Reads the piece `hash` names over `range`, or all of it, from `txn`.
async fn read_in(
    txn: &dyn Txn,
    hash: PieceHash,
    range: Option<&Range<usize>>,
) -> PieceResult<Option<Vec<u8>>> {
    let cid = cid_bytes(&hash);
    let Some(stored) = txn.get(&piece_key(&cid)).await? else {
        return Ok(None);
    };
    let header = match decode_header(&stored) {
        Ok(header) => header,
        Err(LayoutError::NotHeader) => {
            let whole = decode_whole(&stored)?;
            // The whole piece is here, so the bytes a range returns are the
            // bytes that hash to its name, whatever window they are in.
            verify(hash, whole)?;
            return Ok(Some(whole[spanned(whole.len(), range)].to_vec()));
        }
        Err(error) => return Err(PieceError::Layout(error)),
    };
    let placement = Placement::from_header(header);
    let window = spanned(header.len, range);
    // decode_header bounds this by the parts it names: no blind allocation
    let mut value = Vec::with_capacity(window.len());
    for (index, held) in placement.slices_for_range(window.start, window.end) {
        let named = placement.part_bytes(index);
        let part = txn.get(&piece_part_key(&cid, index)).await?;
        let Some(part) = part else {
            return Err(PieceError::MissingPart { hash, index });
        };
        // A part holds the bytes the header names for it, never fewer or more:
        // a range that stops before a shorter part's end reads the same state
        // `get` refuses.
        if part.len() != named.len() {
            return Err(PieceError::ShortPart {
                hash,
                index,
                expected: named.len(),
                found: part.len(),
            });
        }
        let at = held.start - named.start;
        value.extend_from_slice(&part[at..held.end - named.start]);
    }
    if window.start == 0 && window.end == header.len {
        // Every part of the piece is here, so the piece is checked whole.
        verify(hash, &value)?;
    }
    Ok(Some(value))
}

/// `range` clamped to a value of `len` bytes, or all of it.
fn spanned(len: usize, range: Option<&Range<usize>>) -> Range<usize> {
    let Some(range) = range else {
        return 0..len;
    };
    let start = range.start.min(len);
    start..range.end.clamp(start, len)
}

/// Refuses a piece of `len` bytes longer than the longest piece there is,
/// before any of the bytes are hashed: a refusal costs no more than the length
/// it reports.
fn bound(len: usize) -> PieceResult<()> {
    if len > MAX_PIECE_LEN {
        return Err(PieceError::Layout(LayoutError::TooBig {
            len: len as u64,
            ceiling: MAX_PIECE_LEN,
        }));
    }
    Ok(())
}

/// Refuses `bytes` that are not the piece `hash` names.
fn verify(hash: PieceHash, bytes: &[u8]) -> PieceResult<()> {
    let actual = PieceHash::of(bytes);
    if actual != hash {
        return Err(PieceError::NotNamed { hash, actual });
    }
    Ok(())
}

/// One attempt at writing a piece: its header or whole value, and its parts.
struct PutPiece {
    cid: Vec<u8>,
    bytes: Vec<u8>,
    placement: Placement,
}

impl RetryAttemptFn for PutPiece {
    fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let piece = piece_key(&self.cid);
            match &self.placement {
                Placement::Whole => {
                    // A piece the store holds is stored once: a re-put writes
                    // nothing rather than the same bytes again.
                    if !txn.has(&piece).await? {
                        txn.set(&piece, &encode_whole(&self.bytes)).await?;
                    }
                }
                Placement::Parts { count, .. } => {
                    if let Some(header) = self.placement.header() {
                        if !txn.has(&piece).await? {
                            txn.set(&piece, &header.encode()).await?;
                        }
                    }
                    for index in 0..*count {
                        let key = piece_part_key(&self.cid, index);
                        if txn.has(&key).await? {
                            continue;
                        }
                        let part = self.placement.part_bytes(index);
                        txn.set(&key, &self.bytes[part]).await?;
                    }
                }
            }
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "piece_store_tests.rs"]
mod tests;
