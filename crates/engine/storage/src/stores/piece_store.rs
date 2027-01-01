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

use defra_core::{KeyId, PieceKey, SealRef};
use pieces::{ListRoot, Piece, PieceHash, PieceList, ValueId};
use rapidhash::RapidHashSet;
use thiserror::Error;

use crate::corekv::{
    transact, PieceFailure, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryOptions,
    RetryTxn, Store, Txn,
};
use crate::dyn_store::DynStore;
use crate::keys::{BlobUploadKey, PieceHeldKey, PieceUseKey};
use crate::stores::piece_holds::{PieceHold, PieceWriters};
use crate::stores::piece_keys::{list_key, piece_key, piece_part_key, seal_key};
use crate::stores::piece_layout::{
    cid_bytes, decode_header, decode_whole, encode_whole, place, LayoutError, Placement, CAP,
    MAX_PIECE_LEN, TAG_LEN,
};

/// The most bytes of pieces and list one commit carries, or one larger piece
/// or list alone. A small device cannot hold a whole value in a transaction.
pub const COMMIT_BYTES: usize = 1024 * 1024;

/// The most records of a list's pieces one commit carries.
const COMMIT_RECORDS: usize = 4096;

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
    /// The bytes stored under a list key are not a piece list.
    #[error("piece list {root} is not a readable list: {cause}")]
    List {
        /// The root the list was read as.
        root: ListRoot,
        /// What the bytes failed to read as.
        cause: pieces::Error,
    },
    /// A CID that does not name a piece list.
    #[error("CID {0} does not address a piece list")]
    NotList(String),
    /// No list is stored under the root a value names.
    #[error("piece list {root} is not stored")]
    MissingList {
        /// The root the list was looked up by.
        root: ListRoot,
    },
    /// The bytes stored under a list key are a list whose root is another.
    #[error("piece list named {expected} holds a list whose root is {actual}")]
    ListRoot {
        /// The root the list was read as.
        expected: ListRoot,
        /// The root the stored bytes have.
        actual: ListRoot,
    },
    /// The bytes stored under a seal key are not a 32-byte key.
    #[error("seal key of root {root} holds {found} bytes, not 32")]
    SealShape {
        /// The root the key was read as.
        root: ListRoot,
        /// The bytes stored under the key.
        found: usize,
    },
    /// The bytes stored under a seal key are a key whose id is another.
    #[error("seal key of root {root} holds a key whose id is {actual}, not {expected}")]
    SealKeyId {
        /// The root the key was read as.
        root: ListRoot,
        /// The id the seal names.
        expected: KeyId,
        /// The id of the key stored.
        actual: KeyId,
    },
    /// No key is stored for a sealed value.
    #[error("no key is stored for sealed value {root}")]
    MissingSeal {
        /// The root of the sealed value.
        root: ListRoot,
    },
    /// A sealed value's list adds up to a length no blocks make.
    #[error("sealed value {root} holds {stored} bytes, a length no sealed value has")]
    SealedLength {
        /// The root of the sealed value.
        root: ListRoot,
        /// The bytes the list holds.
        stored: u64,
    },
    /// A sealed value's bytes do not open with the key stored for it.
    #[error("sealed value {root} does not open with its key")]
    SealBroken {
        /// The root of the sealed value.
        root: ListRoot,
    },
    /// A value could not be sealed with its key.
    #[error("seal value: {0}")]
    Seal(crypto::Error),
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
#[derive(Clone)]
pub struct PieceStore {
    store: DynStore,
    retry: RetryOptions,
    writers: Arc<PieceWriters>,
    hold: Option<Arc<PieceHold>>,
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
        Ok(Self {
            store,
            retry,
            writers: Arc::default(),
            hold: None,
        })
    }

    /// Pieces in the already-erased `store`, refused when a value cannot hold a
    /// whole piece and its tag.
    pub fn from_dyn(store: DynStore, retry: RetryOptions) -> crate::Result<Self> {
        if let Some(max) = store.max_value_size() {
            if max < CAP + TAG_LEN {
                return Err(PieceError::StoreTooSmall {
                    needed: CAP + TAG_LEN,
                    max,
                }
                .into());
            }
        }
        Ok(Self {
            store,
            retry,
            writers: Arc::default(),
            hold: None,
        })
    }

    /// This store for one writer: what it puts, or finds already stored, stays
    /// until every clone of [`Self::hold`] is dropped.
    #[must_use]
    pub fn for_writer(&self) -> Self {
        Self {
            hold: Some(Arc::new(self.writers.begin())),
            ..self.clone()
        }
    }

    /// What keeps this writer's pieces. `None` for a store that is no writer's.
    pub fn hold(&self) -> Option<Arc<PieceHold>> {
        self.hold.clone()
    }

    /// The writers that run now.
    pub fn writers(&self) -> &PieceWriters {
        &self.writers
    }

    fn hold_key(&self, target: &cid::Cid) -> Option<Vec<u8>> {
        let hold = self.hold.as_ref()?;
        Some(held_key(PieceUseKey::hold(
            &target.to_string(),
            &hold.writer(),
        )))
    }

    /// Stores a value's `pieces` and the `list` that names them, sharing commits.
    pub async fn put_cut(&self, pieces: &[Piece], list: &PieceList) -> crate::Result<ListRoot> {
        self.write_cut(pieces, Some(self.list_put(list, None).await?))
            .await?;
        Ok(list.root())
    }

    /// [`Self::put_cut`] for a value `uploader` sent, recorded so that writer may name it.
    pub async fn put_cut_uploaded(
        &self,
        uploader: &str,
        id: ValueId,
        pieces: &[Piece],
        list: &PieceList,
    ) -> crate::Result<ListRoot> {
        let record = held_key(BlobUploadKey::bytes_for(&id.to_cid().to_string(), uploader));
        let record = Some((record, list.root_cid().to_bytes()));
        self.write_cut(pieces, Some(self.list_put(list, record).await?))
            .await?;
        Ok(list.root())
    }

    /// [`Self::put_cut`] for a value sealed with `key`, which is stored with the list.
    /// `uploaded` is who may name which value.
    pub async fn put_sealed(
        &self,
        uploaded: Option<(&str, ValueId)>,
        pieces: &[Piece],
        list: &PieceList,
        key: &PieceKey,
    ) -> crate::Result<ListRoot> {
        let seal = SealRef {
            root: list.root(),
            key: key.id(),
        };
        let record = uploaded.map(|(uploader, id)| {
            let record = BlobUploadKey::bytes_for(&id.to_cid().to_string(), uploader);
            (held_key(record), seal.to_string().into_bytes())
        });
        let mut put = self.list_put(list, record).await?;
        put.seal = Some(PutSeal::new(list.root(), key));
        self.write_cut(pieces, Some(put)).await?;
        Ok(list.root())
    }

    /// Stores `pieces` of a value whose list is not known yet, sharing commits.
    pub async fn put_pieces(&self, pieces: &[Piece]) -> crate::Result<()> {
        self.write_cut(pieces, None).await
    }

    async fn write_cut(&self, pieces: &[Piece], list: Option<PutList>) -> crate::Result<()> {
        let mut cut = PutCut::default();
        let mut held = 0;
        for piece in pieces {
            let bytes = piece.bytes();
            bound(bytes.len())?;
            if held > 0 && held + bytes.len() > COMMIT_BYTES {
                self.commit(std::mem::take(&mut cut)).await?;
                held = 0;
            }
            held += bytes.len();
            cut.pieces.push(self.piece_put(&piece.hash(), bytes, None));
        }
        // The list goes last: a stored list never names a piece that is not stored.
        let list_len = list.as_ref().map_or(0, |list| list.bytes.len());
        if held > 0 && held + list_len > COMMIT_BYTES {
            self.commit(std::mem::take(&mut cut)).await?;
        }
        cut.list = list;
        if !cut.pieces.is_empty() || cut.list.is_some() {
            self.commit(cut).await?;
        }
        Ok(())
    }

    async fn commit<A>(&self, attempt: A) -> PieceResult<()>
    where
        A: RetryAttemptFn + 'static,
    {
        transact::<_, ()>(&self.store, self.retry, None, Box::new(attempt))
            .await
            .map_err(|error| PieceError::Store(error.into_storage()))
    }

    fn piece_put(&self, hash: &PieceHash, bytes: &[u8], record: Option<Vec<u8>>) -> PutPiece {
        PutPiece {
            cid: cid_bytes(hash),
            bytes: bytes.to_vec(),
            placement: place(bytes.len()),
            record,
            hold: self.hold_key(&hash.to_cid()),
        }
    }

    /// Records that a stored `list` uses its pieces, for one stored without.
    pub async fn record_list(&self, list: &PieceList) -> crate::Result<()> {
        Ok(self.put_records(&use_records(list)).await?)
    }

    async fn put_records(&self, records: &[Vec<u8>]) -> PieceResult<()> {
        for records in records.chunks(COMMIT_RECORDS) {
            self.commit(PutRecords(records.to_vec())).await?;
        }
        Ok(())
    }

    /// The put of `list`. A long list's records go ahead of it in commits of
    /// their own, after the hold on the list: a sweep of an older copy of the
    /// list would take them otherwise.
    async fn list_put(
        &self,
        list: &PieceList,
        record: Option<(Vec<u8>, Vec<u8>)>,
    ) -> crate::Result<PutList> {
        let hold = self.hold_key(&list.root_cid());
        let mut uses = use_records(list);
        if uses.len() > COMMIT_RECORDS {
            if let Some(hold) = &hold {
                self.commit(PutRecords(vec![hold.clone()])).await?;
            }
            self.put_records(&uses).await?;
            uses.clear();
        }
        Ok(PutList {
            key: list_key(&list.root_cid().to_bytes()),
            bytes: list.encode(),
            record,
            seal: None,
            hold,
            uses,
        })
    }

    /// Stores `list` under its root and returns the root.
    ///
    /// The put is blind like a piece's: a root the store already holds is
    /// skipped, and the root pins the list's bytes, so an existing value names
    /// the same list.
    pub async fn put_list(&self, list: &PieceList) -> crate::Result<ListRoot> {
        self.write_list(list, None).await
    }

    /// [`Self::put_list`] for a list fetched for `doc_id`, recorded as that document's.
    pub async fn put_list_for(&self, doc_id: &str, list: &PieceList) -> crate::Result<ListRoot> {
        let record = held_key(PieceHeldKey::list(&list.root_cid().to_string(), doc_id));
        self.write_list(list, Some((record, Vec::new()))).await
    }

    async fn write_list(
        &self,
        list: &PieceList,
        record: Option<(Vec<u8>, Vec<u8>)>,
    ) -> crate::Result<ListRoot> {
        let root = list.root();
        let attempt = Box::new(self.list_put(list, record).await?);
        transact::<_, ()>(&self.store, self.retry, None, attempt)
            .await
            .map_err(|error| PieceError::Store(error.into_storage()))?;
        Ok(root)
    }

    /// The list `root` names, or `None` when it is not stored. Bytes that do
    /// not read as a canonical list, or as a list of another root, are refused.
    pub async fn get_list(&self, root: ListRoot) -> crate::Result<Option<PieceList>> {
        let key = list_key(&root.to_cid().to_bytes());
        let txn = self.store.new_txn(true).await?;
        let stored = txn.get(&key).await;
        txn.discard();
        let Some(bytes) = stored? else {
            return Ok(None);
        };
        let list = PieceList::decode(&bytes).map_err(|cause| PieceError::List { root, cause })?;
        let actual = list.root();
        if actual != root {
            return Err(PieceError::ListRoot {
                expected: root,
                actual,
            }
            .into());
        }
        Ok(Some(list))
    }

    /// Stores the key a sealed value's pieces are sealed with. Another key for
    /// the same root is kept beside it.
    pub async fn put_seal(&self, root: ListRoot, key: &PieceKey) -> crate::Result<()> {
        let attempt = Box::new(PutSeal::new(root, key));
        transact::<_, ()>(&self.store, self.retry, None, attempt)
            .await
            .map_err(|error| PieceError::Store(error.into_storage()).into())
    }

    /// The key `seal` names, or `None` when it is not stored.
    pub async fn seal(&self, seal: SealRef) -> crate::Result<Option<PieceKey>> {
        let key = seal_key(&seal.root.to_cid().to_bytes(), seal.key.as_bytes());
        let txn = self.store.new_txn(true).await?;
        let stored = txn.get(&key).await;
        txn.discard();
        let Some(bytes) = stored? else {
            return Ok(None);
        };
        let found = bytes.len();
        let slice: &[u8] = &bytes;
        let bytes: [u8; 32] = slice.try_into().map_err(|_| PieceError::SealShape {
            root: seal.root,
            found,
        })?;
        let key = PieceKey::new(bytes);
        if key.id() != seal.key {
            return Err(PieceError::SealKeyId {
                root: seal.root,
                expected: seal.key,
                actual: key.id(),
            }
            .into());
        }
        Ok(Some(key))
    }

    /// The storage failure for a `pieces` root CID that names no piece list.
    pub fn not_list_error(cid: &cid::Cid) -> crate::Error {
        PieceError::NotList(cid.to_string()).into()
    }

    /// Holds the list `root` for this writer, and so every piece it names.
    /// `false` when the list is not stored.
    pub async fn hold_list(&self, root: ListRoot) -> crate::Result<bool> {
        let attempt = Box::new(HoldList {
            key: list_key(&root.to_cid().to_bytes()),
            hold: self.hold_key(&root.to_cid()),
        });
        transact(&self.store, self.retry, None, attempt)
            .await
            .map_err(|error| PieceError::Store(error.into_storage()).into())
    }

    /// The list `root` names, refused when it is not stored.
    pub async fn require_list(&self, root: ListRoot) -> crate::Result<PieceList> {
        self.get_list(root)
            .await?
            .ok_or_else(|| PieceError::MissingList { root }.into())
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
        self.write(hash, bytes, None).await?;
        Ok(hash)
    }

    /// Stores `bytes`, which must be the piece `hash` names.
    ///
    /// Like [`Self::put`], a key the store already holds is skipped and a part
    /// it lacks is written, so a damaged value is left as it is.
    pub async fn put_verified(&self, hash: PieceHash, bytes: &[u8]) -> crate::Result<()> {
        named(hash, bytes)?;
        self.write(hash, bytes, None).await?;
        Ok(())
    }

    /// [`Self::put_verified`] for a piece of `root` fetched for `doc_id`, recorded as that document's.
    pub async fn put_piece_for(
        &self,
        doc_id: &str,
        root: ListRoot,
        hash: PieceHash,
        bytes: &[u8],
    ) -> crate::Result<()> {
        named(hash, bytes)?;
        let record = piece_record(doc_id, root, hash);
        self.write(hash, bytes, Some(record)).await?;
        Ok(())
    }

    /// Whether the list `root` was fetched for `doc_id`.
    pub async fn fetched_list(&self, doc_id: &str, root: ListRoot) -> crate::Result<bool> {
        let key = held_key(PieceHeldKey::list(&root.to_cid().to_string(), doc_id));
        let txn = self.store.new_txn(true).await?;
        let has = txn.has(&key).await;
        txn.discard();
        has
    }

    /// The places in `list` of the pieces under `ranges` that were never fetched for
    /// `doc_id`, each piece once.
    pub async fn unfetched(
        &self,
        doc_id: &str,
        list: &PieceList,
        ranges: &[Range<u64>],
    ) -> crate::Result<Vec<usize>> {
        let txn = self.store.new_txn(true).await?;
        let missing = unfetched_in(&*txn, doc_id, list, ranges).await;
        txn.discard();
        missing
    }

    /// Whether the piece `hash` names is stored.
    pub async fn has(&self, hash: PieceHash) -> crate::Result<bool> {
        let txn = self.store.new_txn(true).await?;
        let has = txn.has(&piece_key(&cid_bytes(&hash))).await;
        txn.discard();
        has
    }

    /// The pieces of `list` that are stored, each once.
    pub async fn stored_of(&self, list: &PieceList) -> crate::Result<Vec<PieceHash>> {
        let txn = self.store.new_txn(true).await?;
        let stored = stored_in(&*txn, list).await;
        txn.discard();
        stored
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

    async fn write(
        &self,
        hash: PieceHash,
        bytes: &[u8],
        record: Option<Vec<u8>>,
    ) -> PieceResult<()> {
        let attempt = Box::new(self.piece_put(&hash, bytes, record));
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

async fn stored_in(txn: &dyn Txn, list: &PieceList) -> crate::Result<Vec<PieceHash>> {
    let mut seen = RapidHashSet::default();
    let mut stored = Vec::new();
    for entry in list.entries() {
        let hash = entry.hash();
        if seen.insert(hash) && txn.has(&piece_key(&cid_bytes(&hash))).await? {
            stored.push(hash);
        }
    }
    Ok(stored)
}

/// The raw store key of a systemstore record.
fn held_key(key: Vec<u8>) -> Vec<u8> {
    crate::namespace::Namespace::Systemstore.prefix_key(&key)
}

/// The raw store key recording that `doc_id` has the piece `hash` of `root`.
fn piece_record(doc_id: &str, root: ListRoot, hash: PieceHash) -> Vec<u8> {
    held_key(PieceHeldKey::piece(
        &root.to_cid().to_string(),
        doc_id,
        &hash.to_cid().to_string(),
    ))
}

/// Refuses `bytes` a caller hands over as the piece `hash` when they are not.
fn named(hash: PieceHash, bytes: &[u8]) -> PieceResult<()> {
    bound(bytes.len())?;
    let actual = PieceHash::of(bytes);
    if actual != hash {
        return Err(PieceError::HashMismatch {
            expected: hash,
            actual,
        });
    }
    Ok(())
}

/// The places in `list` of the pieces under `ranges`, each piece once.
pub fn places_under(list: &PieceList, ranges: &[Range<u64>]) -> Vec<usize> {
    let mut seen = RapidHashSet::default();
    ranges
        .iter()
        .filter(|range| range.start < range.end)
        .filter_map(|range| list.range(range.start, range.end - range.start))
        .flat_map(|region| region.from..=region.to)
        .filter(|&place| {
            list.entries()
                .get(place)
                .is_some_and(|entry| seen.insert(entry.hash()))
        })
        .collect()
}

/// [`PieceStore::unfetched`] on `txn`, so the caller discards it on every path.
async fn unfetched_in(
    txn: &dyn Txn,
    doc_id: &str,
    list: &PieceList,
    ranges: &[Range<u64>],
) -> crate::Result<Vec<usize>> {
    let root = list.root();
    let mut missing = Vec::new();
    for place in places_under(list, ranges) {
        let record = piece_record(doc_id, root, list.entries()[place].hash());
        if !txn.has(&record).await? {
            missing.push(place);
        }
    }
    Ok(missing)
}

/// Refuses `bytes` that are not the piece `hash` names.
fn verify(hash: PieceHash, bytes: &[u8]) -> PieceResult<()> {
    let actual = PieceHash::of(bytes);
    if actual != hash {
        return Err(PieceError::NotNamed { hash, actual });
    }
    Ok(())
}

/// One commit of a value: some of its pieces, and its list with the last ones.
#[derive(Default)]
struct PutCut {
    pieces: Vec<PutPiece>,
    list: Option<PutList>,
}

impl RetryAttemptFn for PutCut {
    fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            for piece in &mut self.pieces {
                piece.run(txn).await?;
            }
            if let Some(list) = &mut self.list {
                list.run(txn).await?;
            }
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

/// One attempt at writing a piece list under its root.
struct PutList {
    key: Vec<u8>,
    bytes: Vec<u8>,
    /// The raw key and the value recording the list as fetched for a document or
    /// uploaded by an identity, if any.
    record: Option<(Vec<u8>, Vec<u8>)>,
    /// The key of a sealed value. A record must never name a value without it.
    seal: Option<PutSeal>,
    /// The raw key of the writer's hold on the list. Written even when the list
    /// is stored: a commit that writes nothing is not checked against a sweep.
    hold: Option<Vec<u8>>,
    /// The raw keys recording that the list names its pieces.
    uses: Vec<Vec<u8>>,
}

/// One attempt at holding a list that is stored.
struct HoldList {
    key: Vec<u8>,
    hold: Option<Vec<u8>>,
}

impl RetryAttemptFn for HoldList {
    fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let stored = txn.has(&self.key).await?;
            if let Some(hold) = self.hold.as_ref().filter(|_| stored) {
                txn.set(hold, &[]).await?;
            }
            Ok(Box::new(stored) as RetryAttemptValue)
        })
    }
}

/// The keys that record each piece of `list` as used by it.
fn use_records(list: &PieceList) -> Vec<Vec<u8>> {
    let root = list.root_cid().to_string();
    let mut seen = RapidHashSet::default();
    list.entries()
        .iter()
        .filter(|entry| seen.insert(entry.hash()))
        .map(|entry| {
            let piece = entry.hash().to_cid().to_string();
            held_key(PieceUseKey::in_list(&piece, &root))
        })
        .collect()
}

/// One commit of empty records.
struct PutRecords(Vec<Vec<u8>>);

impl RetryAttemptFn for PutRecords {
    fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            for key in &self.0 {
                txn.set(key, &[]).await?;
            }
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

impl RetryAttemptFn for PutList {
    fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            if !txn.has(&self.key).await? {
                txn.set(&self.key, &self.bytes).await?;
                for key in &self.uses {
                    txn.set(key, &[]).await?;
                }
            }
            if let Some(hold) = &self.hold {
                txn.set(hold, &[]).await?;
            }
            if let Some(seal) = &mut self.seal {
                seal.run(txn).await?;
            }
            if let Some((key, value)) = &self.record {
                txn.set(key, value).await?;
            }
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

/// One attempt at writing a sealed value's key under its root.
struct PutSeal {
    key: Vec<u8>,
    bytes: Vec<u8>,
}

impl PutSeal {
    fn new(root: ListRoot, key: &PieceKey) -> Self {
        Self {
            key: seal_key(&root.to_cid().to_bytes(), key.id().as_bytes()),
            bytes: key.as_bytes().to_vec(),
        }
    }
}

impl RetryAttemptFn for PutSeal {
    fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            if !txn.has(&self.key).await? {
                txn.set(&self.key, &self.bytes).await?;
            }
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

/// One attempt at writing a piece: its header or whole value, and its parts.
struct PutPiece {
    cid: Vec<u8>,
    bytes: Vec<u8>,
    placement: Placement,
    /// The raw key recording the piece as fetched for a document, if any.
    record: Option<Vec<u8>>,
    /// The raw key of the writer's hold, written as [`PutList::hold`] is.
    hold: Option<Vec<u8>>,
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
            for record in self.record.iter().chain(&self.hold) {
                txn.set(record, &[]).await?;
            }
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "piece_store_tests.rs"]
mod tests;
