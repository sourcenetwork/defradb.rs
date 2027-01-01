//! A Blob value past the inline limit is cut into pieces and a list: the field
//! keeps `{hash, size, pieces}`, its identity stays `{hash, size}`, and a piece
//! already stored is not stored again.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use db::{AutoCommitMutator, DB};
use defra_core::{BlobValue, CrdtDelta, RequestContext};
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;
use rapidhash::RapidHashSet;
use regolith::sync::{OnceCell, SegQueue};
use storage::corekv::{
    intercept_retry_writes, private::Sealed, IterOptions, Iterator as _, RetryAttempt,
    RetryAttemptError, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryOptions,
    RetryTxn, Store, Txn,
};
use storage::RegolithStore;

use crate::common::schema::parsed;

const SDL: &str = "type Recording { title: String audio: Blob }";
/// The smallest `@pieces` sizes an SDL accepts, so a cut makes many pieces.
const SMALL_PIECES_SDL: &str =
    "type Recording { title: String audio: Blob @pieces(min: 4, avg: 4, max: 4) }";

/// The longest value stored inline: at or below it, a value is never cut.
const INLINE_LIMIT: usize = 64 * 1024;
/// A value well over the limit, cut into at least one piece.
const LARGE: usize = 200 * 1024;

/// `len` deterministic, varied bytes, so the cutter finds boundaries in them.
fn bytes(len: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as u8
        })
        .collect()
}

async fn node(sdl: &str) -> Arc<DB> {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();
    db
}

async fn create_recording(db: &Arc<DB>, sdl: &str, title: &str, audio: &[u8]) -> DocID {
    let mut doc = Document::new(parsed(sdl));
    doc.set("title", NormalValue::String(title.to_owned()))
        .unwrap();
    doc.set(
        "audio",
        NormalValue::Blob(BlobValue::inline(audio.to_vec())),
    )
    .unwrap();
    AutoCommitMutator::new(Arc::clone(db))
        .create("Recording", doc)
        .await
        .unwrap()
        .doc_id
}

/// The stored keys beginning with `prefix`: piece keys begin `f`, part keys
/// `fp` and list keys `l`.
async fn keys_with_prefix(db: &Arc<DB>, prefix: &[u8]) -> Vec<Vec<u8>> {
    let txn = db.store().new_txn(true).await.unwrap();
    let mut iterator = txn
        .iterator(IterOptions::new().with_prefix(prefix.to_vec()))
        .await
        .unwrap();
    let mut keys = Vec::new();
    while let Some(pair) = iterator.next().await.unwrap() {
        keys.push(pair.key);
    }
    txn.discard();
    keys
}

/// The keys of a Blob value's CBOR map.
fn map_keys(data: &[u8]) -> Vec<String> {
    let value: ciborium::Value = ciborium::from_reader(data).unwrap();
    value
        .as_map()
        .expect("a Blob value is a map")
        .iter()
        .map(|(key, _)| key.as_text().expect("a text key").to_owned())
        .collect()
}

/// The `audio` field's stored value: the Blob its LWW block holds, and the
/// keys of that Blob's CBOR map.
async fn audio_field(db: &Arc<DB>, doc_id: &DocID) -> (BlobValue, Vec<String>) {
    let txn = db.new_txn(true).await.unwrap();
    let doc_ref = db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &doc_id.to_string())
        .await
        .unwrap()
        .expect("the document is stored");
    let heads = db::block::heads::document::load(&txn.headstore().unwrap(), doc_ref.doc_short_id)
        .await
        .unwrap();
    let blockstore = txn.blockstore().unwrap();
    let mut stack = db::block::heads::document::live_cids(&heads);
    let mut seen = RapidHashSet::default();
    let mut found = None;
    while let Some(cid) = stack.pop() {
        if !seen.insert(cid) {
            continue;
        }
        let stored = blockstore.get(&cid.to_bytes()).await.unwrap().unwrap();
        let block = defra_core::Block::from_dag_cbor(&stored).unwrap();
        if let CrdtDelta::Lww(delta) = &block.delta {
            if delta.field_name == "audio" {
                found = Some((
                    BlobValue::from_cbor(&delta.data).unwrap(),
                    map_keys(&delta.data),
                ));
            }
        }
        stack.extend(block.all_links());
    }
    drop(blockstore);
    let _ = txn.discard();
    found.expect("the audio field has a block")
}

#[test]
fn a_blob_over_the_inline_limit_stores_pieces_and_a_list() {
    workers::block_on(async {
        let db = node(SDL).await;
        let data = bytes(LARGE);
        let doc_id = create_recording(&db, SDL, "talk", &data).await;

        let (blob, keys) = audio_field(&db, &doc_id).await;
        assert_eq!(keys, ["hash", "size", "pieces"]);
        assert_eq!(blob.size(), LARGE as u64);
        assert_eq!(blob.inline_bytes(), None);
        let root = blob.pieces_root().expect("the value names its list");

        let list = db
            .piece_store()
            .get_list(root)
            .await
            .unwrap()
            .expect("the list is stored");
        assert_eq!(list.total_len(), LARGE as u64);
        assert!(
            !keys_with_prefix(&db, b"f").await.is_empty(),
            "pieces are stored"
        );
        let lists = keys_with_prefix(&db, b"l").await;
        assert_eq!(lists.len(), 1, "the list is stored once");
        assert!(lists[0].ends_with(&root.to_cid().to_bytes()));
    })
    .unwrap();
}

#[test]
fn the_inline_limit_keeps_a_value_inline_and_cuts_one_byte_more() {
    workers::block_on(async {
        let inline = node(SDL).await;
        let data = bytes(INLINE_LIMIT);
        let doc_id = create_recording(&inline, SDL, "inline", &data).await;
        let (blob, keys) = audio_field(&inline, &doc_id).await;
        assert_eq!(keys, ["hash", "size", "bytes"]);
        assert_eq!(blob.inline_bytes(), Some(data.as_slice()));
        assert!(keys_with_prefix(&inline, b"f").await.is_empty());
        assert!(keys_with_prefix(&inline, b"l").await.is_empty());

        let cut = node(SDL).await;
        let data = bytes(INLINE_LIMIT + 1);
        let doc_id = create_recording(&cut, SDL, "cut", &data).await;
        let (blob, keys) = audio_field(&cut, &doc_id).await;
        assert_eq!(keys, ["hash", "size", "pieces"]);
        assert_eq!(blob.size(), (INLINE_LIMIT + 1) as u64);
        assert!(!keys_with_prefix(&cut, b"f").await.is_empty());
        assert_eq!(keys_with_prefix(&cut, b"l").await.len(), 1);
    })
    .unwrap();
}

/// The transactions the store commits while one document with `audio` is created.
async fn commits_to_create(db: &Arc<DB>, title: &str, audio: &[u8]) -> u64 {
    let stats = db.store().transaction_stats_handle().unwrap();
    let before = stats.snapshot().commits;
    create_recording(db, SDL, title, audio).await;
    stats.snapshot().commits - before
}

/// The price of a cut, so a change that adds a commit to it shows.
#[test]
fn a_cut_value_costs_one_commit_a_mebibyte() {
    workers::block_on(async {
        const MIB: usize = 1024 * 1024;
        let db = node(SDL).await;
        create_recording(&db, SDL, "first", b"warm").await;
        let short = commits_to_create(&db, "short", &bytes(10)).await;
        let inline = commits_to_create(&db, "inline", &bytes(INLINE_LIMIT)).await;
        assert_eq!(inline, short, "an inline value adds no commit");

        // Each value differs from its first byte, so no two share a piece.
        for (title, len, mask) in [
            ("one", INLINE_LIMIT + 1, 1u8),
            ("two", LARGE, 2),
            ("three", MIB - 4096, 3),
        ] {
            let data: Vec<u8> = bytes(len).iter().map(|byte| byte ^ mask).collect();
            let large = commits_to_create(&db, title, &data).await;
            assert_eq!(large, short + 1, "{len} bytes");
        }

        // The pieces fill the first commit, so the list has one of its own.
        let full: Vec<u8> = bytes(MIB).iter().map(|byte| byte ^ 5).collect();
        let large = commits_to_create(&db, "full", &full).await;
        assert_eq!(large, short + 2);

        // Pieces rarely fill a commit exactly, so a long value may need a few more.
        let long: Vec<u8> = bytes(4 * MIB).iter().map(|byte| byte ^ 4).collect();
        let added = commits_to_create(&db, "four", &long).await - short;
        assert!((4..=6).contains(&added), "{added} commits for 4 MiB");
    })
    .unwrap();
}

#[test]
fn one_identity_whatever_the_piece_sizes() {
    workers::block_on(async {
        let data = bytes(LARGE);
        let defaults = node(SDL).await;
        let doc_id = create_recording(&defaults, SDL, "talk", &data).await;
        let (default_blob, _) = audio_field(&defaults, &doc_id).await;

        let small = node(SMALL_PIECES_SDL).await;
        let doc_id = create_recording(&small, SMALL_PIECES_SDL, "talk", &data).await;
        let (small_blob, _) = audio_field(&small, &doc_id).await;

        assert_eq!(
            default_blob.id().to_cid().to_string(),
            small_blob.id().to_cid().to_string()
        );
        assert_eq!(default_blob.size(), small_blob.size());
        assert_ne!(default_blob.pieces_root(), small_blob.pieces_root());
        let many = keys_with_prefix(&small, b"f").await.len();
        let few = keys_with_prefix(&defaults, b"f").await.len();
        assert!(
            many > few,
            "the smaller pieces made {many} piece keys, the default sizes {few}"
        );
    })
    .unwrap();
}

#[test]
fn two_documents_with_one_value_store_its_pieces_once() {
    workers::block_on(async {
        let db = node(SDL).await;
        let data = bytes(LARGE);
        let first = create_recording(&db, SDL, "one", &data).await;
        let stored = keys_with_prefix(&db, b"f").await;
        assert!(!stored.is_empty());

        let second = create_recording(&db, SDL, "two", &data).await;
        assert_ne!(first, second);
        assert_eq!(
            keys_with_prefix(&db, b"f").await,
            stored,
            "the second document stored no piece of its own"
        );
        assert_eq!(keys_with_prefix(&db, b"l").await.len(), 1);
    })
    .unwrap();
}

/// A store whose retried attempts stage a race on the document: after the
/// first attempt that writes a datastore key runs, a competitor writes that
/// key, so the engine runs the attempt again. The piece and list keys each
/// attempt stages are kept, so a test can count what the cut wrote.
#[derive(Clone)]
struct PieceRaceStore {
    inner: Arc<RegolithStore>,
    control: RaceControl,
}

#[derive(Clone, Default)]
struct RaceControl {
    armed: Arc<AtomicBool>,
    raced: Arc<AtomicBool>,
    document_attempts: Arc<AtomicUsize>,
    staged: Arc<SegQueue<Vec<u8>>>,
    /// The first document key written, which the competitor writes too.
    target: Arc<OnceCell<Vec<u8>>>,
}

impl PieceRaceStore {
    fn new() -> Self {
        Self {
            inner: Arc::new(RegolithStore::in_memory().unwrap()),
            control: RaceControl::default(),
        }
    }
}

impl Sealed for PieceRaceStore {}

#[async_trait]
impl Store for PieceRaceStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> storage::corekv::Result<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, RetryAttemptError> {
        let control = self.control.clone();
        let busy = Arc::new(AtomicBool::new(false));
        let attempt = {
            let staged = Arc::clone(&control.staged);
            let target = Arc::clone(&control.target);
            let watched = Arc::clone(&busy);
            intercept_retry_writes(
                attempt,
                Arc::new(move |key: &[u8], value: Option<&[u8]>| {
                    if value.is_none() {
                        return Ok(());
                    }
                    match key.first() {
                        Some(b'f') | Some(b'l') => staged.push(key.to_vec()),
                        Some(b'd') => {
                            watched.store(true, Ordering::SeqCst);
                            let _ = target.set(key.to_vec());
                        }
                        _ => {}
                    }
                    Ok(())
                }),
            )
        };
        let raced = RaceAttempt {
            inner: attempt,
            store: Arc::clone(&self.inner),
            control,
            busy,
        };
        self.inner.transact_retry(options, Box::new(raced)).await
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}

struct RaceAttempt {
    inner: RetryAttempt,
    store: Arc<RegolithStore>,
    control: RaceControl,
    busy: Arc<AtomicBool>,
}

impl RetryAttemptFn for RaceAttempt {
    fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let output = self.inner.run(txn).await?;
            if self.busy.swap(false, Ordering::SeqCst) {
                self.control
                    .document_attempts
                    .fetch_add(1, Ordering::SeqCst);
                if self.control.armed.load(Ordering::SeqCst)
                    && !self.control.raced.swap(true, Ordering::SeqCst)
                {
                    let target = self.control.target.get().cloned();
                    if let Some(key) = target {
                        let mut winner = self.store.new_txn(false).await?;
                        winner.set(&key, b"{}").await?;
                        winner.commit().await?;
                    }
                }
            }
            Ok(output)
        })
    }
}

#[test]
fn a_retried_create_stores_each_piece_once() {
    workers::block_on(async {
        let store = PieceRaceStore::new();
        let control = store.control.clone();
        let db = Arc::new(DB::new(store).unwrap());
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();

        control.armed.store(true, Ordering::SeqCst);
        let data = bytes(LARGE);
        let doc_id = create_recording(&db, SDL, "talk", &data).await;

        assert!(
            control.raced.load(Ordering::SeqCst),
            "a competitor wrote the document key"
        );
        assert_eq!(
            control.document_attempts.load(Ordering::SeqCst),
            2,
            "the create attempt ran again"
        );
        let staged: Vec<_> = std::iter::from_fn(|| control.staged.pop()).collect();
        let mut unique = staged.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(
            unique.len(),
            staged.len(),
            "no piece or list was staged twice"
        );
        let stored = keys_with_prefix(&db, b"f").await;
        assert!(!stored.is_empty());
        assert_eq!(
            stored.len(),
            unique.iter().filter(|key| key[0] == b'f').count(),
            "every staged piece key is stored once"
        );
        let (blob, _) = audio_field(&db, &doc_id).await;
        assert_eq!(blob.size(), LARGE as u64);
        assert!(blob.pieces_root().is_some());
    })
    .unwrap();
}
