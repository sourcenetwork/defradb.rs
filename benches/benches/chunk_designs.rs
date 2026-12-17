//! Compares designs for chunked text, on the real write and merge paths.
//!
//! - `collection`: `body: String @chunk`, a last-writer-wins text with a
//!   generated chunk collection whose documents replicate.
//! - `collection_text`: `body: String @chunk @crdt(type: "text")` (#3590).
//! - `chunks_only`: #4401 emulated: no body field; the parent holds an LWW list
//!   of piece IDs and each piece is a Text CRDT document. Pieces never split or
//!   merge here, and only the parent's delete ships (#4400).
//! - `local_index`: `body: String @crdt(type: "text")` with chunks kept in a
//!   local-only index. That index does not exist yet, so it is emulated: after
//!   each write or merge the bench splits the new text with the same splitter
//!   and writes the changed chunk entries in a second transaction. A real index
//!   would write them inside the document's own transaction, so its numbers here
//!   carry one extra commit.
//!
//! `cargo bench -p benches --bench chunk_designs`. CHUNK_BENCH_EDITS (default 30)
//! sets edits per size, CHUNK_BENCH_SIZES the paragraph counts (default 16,128,1024).
//! Results are JSON lines on stdout.

use std::sync::Arc;
use std::time::{Duration, Instant};

use blockstore::{Blockstore, DefraBlockstore};
use cid::Cid;
use db::chunk::split::{split, ChunkConfig, SplitterVersion};
use db::merge::DbMergeHandler;
use db::DB;
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use rapidhash::{HashMapExt, HashSetExt, RapidHashSet};
use serde_json::{json, Value};
use storage::corekv::{IterOptions, Reader, Writer};
use storage::{RegolithStore, RegolithStoreOptions};

mod common;

const MAX_CHARS: u32 = 1600;
const CREATOR: &str = "did:key:z6MkchunkDesignsBench";
const INDEX_PREFIX: &[u8] = b"/zchunk/";
const WORDS: [&str; 24] = [
    "ledger", "merge", "replica", "vector", "paragraph", "network", "history", "causal", "block",
    "index", "query", "garden", "river", "mountain", "signal", "harbor", "lantern", "meadow",
    "orbit", "copper", "willow", "thunder", "canvas", "pebble",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Design {
    Collection,
    CollectionText,
    LocalIndex,
    ChunksOnly,
}

impl Design {
    fn name(self) -> &'static str {
        match self {
            Self::Collection => "collection",
            Self::CollectionText => "collection_text",
            Self::LocalIndex => "local_index",
            Self::ChunksOnly => "chunks_only",
        }
    }

    fn has_chunk_docs(self) -> bool {
        matches!(self, Self::Collection | Self::CollectionText)
    }

    fn sdl(self) -> String {
        match self {
            Self::Collection => format!(
                "type Article {{ title: String body: String @chunk(maxChars: {MAX_CHARS}) }}"
            ),
            Self::CollectionText => format!(
                r#"type Article {{ title: String body: String @chunk(maxChars: {MAX_CHARS}) @crdt(type: "text") }}"#
            ),
            Self::LocalIndex => {
                r#"type Article { title: String body: String @crdt(type: "text") }"#.to_string()
            }
            Self::ChunksOnly => r#"type Article { title: String chunks: [String] }
type Piece { text: String @crdt(type: "text") }"#
                .to_string(),
        }
    }
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % n.max(1) as u64) as usize
    }
}

fn paragraph(rng: &mut Rng) -> Vec<String> {
    let target = 380 + rng.below(240);
    let mut words = Vec::new();
    let mut len = 0;
    while len < target {
        let word = WORDS[rng.below(WORDS.len())].to_string();
        len += word.len() + 1;
        words.push(word);
        if rng.below(12) == 0 {
            words.last_mut().unwrap().push('.');
        }
    }
    words.last_mut().unwrap().push('.');
    words
}

fn body(paragraphs: &[Vec<String>]) -> String {
    paragraphs
        .iter()
        .map(|words| words.join(" "))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The single replace that turns `old` into `new`, in characters (ASCII here).
fn replace_op(old: &str, new: &str) -> (usize, usize, String) {
    let prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = old[prefix..]
        .bytes()
        .rev()
        .zip(new[prefix..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (
        prefix,
        old.len() - prefix - suffix,
        new[prefix..new.len() - suffix].to_string(),
    )
}

fn chunk_config() -> ChunkConfig {
    ChunkConfig::new(SplitterVersion::CURRENT.number(), MAX_CHARS as usize, 0).unwrap()
}

struct Node {
    db: Arc<DB>,
    store: Arc<RegolithStore>,
    runner: QueryRunner<db::LensedAutoCommitFetcher>,
    collection_id: String,
    _dir: tempfile::TempDir,
}

impl Node {
    async fn new(design: Design) -> Self {
        Self::with_sdl(&design.sdl()).await
    }

    async fn with_sdl(sdl: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            RegolithStore::open_with_options(dir.path(), RegolithStoreOptions::new()).unwrap(),
        );
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), sdl)
            .await
            .unwrap();
        let mut schemas = Vec::new();
        for name in ["Article", "Article__body_chunk", "Piece"] {
            if let Some(collection) = db.get_collection(name).unwrap() {
                schemas.push(collection.schema().clone());
            }
        }
        let collection_id = db
            .get_collection("Article")
            .unwrap()
            .unwrap()
            .collection_id()
            .to_string();
        let runner = QueryRunner::new(db::LensedAutoCommitFetcher::new(db.clone()), schemas)
            .with_mutator(
                Arc::new(db::write::autocommit::AutoCommitMutator::new(db.clone()))
                    as Arc<dyn DocMutator>,
            );
        Self {
            db,
            store,
            runner,
            collection_id,
            _dir: dir,
        }
    }

    async fn gql(&self, request: &str) -> Value {
        let response = self.runner.execute(QueryRequest::new(request.to_string())).await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        response.data.unwrap()
    }

    async fn create(&self, text: &str) -> String {
        let data = self
            .gql(&format!(
                r#"mutation {{ add_Article(input: {{title: "t", body: {}}}) {{ _docID }} }}"#,
                serde_json::to_string(text).unwrap()
            ))
            .await;
        data["add_Article"][0]["_docID"].as_str().unwrap().to_string()
    }

    async fn set_body(&self, doc_id: &str, text: &str) {
        self.gql(&format!(
            r#"mutation {{ update_Article(docID: "{doc_id}", input: {{body: {}}}) {{ _docID }} }}"#,
            serde_json::to_string(text).unwrap()
        ))
        .await;
    }

    async fn replace(&self, doc_id: &str, (at, length, value): &(usize, usize, String)) {
        self.gql(&format!(
            r#"mutation {{ update_Article(docID: "{doc_id}", input: {{replace: {{body: {{at: {at}, length: {length}, value: {}}}}}}}) {{ _docID }} }}"#,
            serde_json::to_string(value).unwrap()
        ))
        .await;
    }

    async fn body(&self, doc_id: &str) -> String {
        let data = self
            .gql(&format!(r#"query {{ Article(docID: "{doc_id}") {{ body }} }}"#))
            .await;
        data["Article"][0]["body"].as_str().unwrap().to_string()
    }

    async fn heads(&self, doc_id: &str) -> Vec<String> {
        let data = self
            .gql(&format!(
                r#"query {{ Article(docID: "{doc_id}") {{ _version {{ cid }} }} }}"#
            ))
            .await;
        data["Article"][0]["_version"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["cid"].as_str().unwrap().to_string())
            .collect()
    }

    /// The current chunk documents of `doc_id`: DocID, head CID and text.
    async fn chunk_docs(&self, doc_id: &str) -> Vec<(String, String, String)> {
        let data = self
            .gql(&format!(
                r#"query {{ Article__body_chunk(filter: {{_sourceID: {{_eq: "{doc_id}"}}}}) {{ _docID text _version {{ cid }} }} }}"#
            ))
            .await;
        data["Article__body_chunk"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["_docID"].as_str().unwrap().to_string(),
                    c["_version"][0]["cid"].as_str().unwrap().to_string(),
                    c["text"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    /// Every block this node stores: what a peer has to receive to hold the same history.
    async fn blocks(&self) -> Vec<(Cid, Vec<u8>)> {
        let txn = self.db.new_txn(true).await.unwrap();
        let view = txn.blockstore().unwrap();
        let mut iter = view.iterator(IterOptions::new()).await.unwrap();
        let mut blocks = Vec::new();
        while let Some(pair) = iter.next().await.unwrap() {
            if let Ok(cid) = Cid::try_from(pair.key.as_slice()) {
                if blockstore::verify_block_cid(&cid, &pair.value).is_ok() {
                    blocks.push((cid, pair.value.to_vec()));
                }
            }
        }
        iter.close().await.unwrap();
        drop((iter, view));
        txn.discard().unwrap();
        blocks
    }

    /// Key and value bytes in the datastore namespace: current state and indexes.
    async fn datastore_bytes(&self) -> (usize, usize) {
        let txn = self.db.new_txn(true).await.unwrap();
        let view = txn.datastore().unwrap();
        let mut iter = view.iterator(IterOptions::new()).await.unwrap();
        let (mut keys, mut bytes) = (0, 0);
        while let Some(pair) = iter.next().await.unwrap() {
            keys += 1;
            bytes += pair.key.len() + pair.value.len();
        }
        iter.close().await.unwrap();
        drop((iter, view));
        txn.discard().unwrap();
        (keys, bytes)
    }

    async fn put_blocks(&self, blocks: &[(Cid, Vec<u8>)]) {
        let store = DefraBlockstore::new(self.store.clone(), false);
        for (cid, bytes) in blocks {
            store.put(cid, bytes).await.unwrap();
        }
    }

    async fn merge(&self, doc_id: &str, cid: &str, blocks: &[(Cid, Vec<u8>)]) -> Duration {
        let collection_id = self.collection_id.clone();
        self.merge_in(&collection_id, doc_id, cid, blocks).await
    }

    async fn merge_chunk(&self, doc_id: &str, cid: &str, blocks: &[(Cid, Vec<u8>)]) -> Duration {
        self.merge_named("Article__body_chunk", doc_id, cid, blocks).await
    }

    async fn merge_named(
        &self,
        name: &str,
        doc_id: &str,
        cid: &str,
        blocks: &[(Cid, Vec<u8>)],
    ) -> Duration {
        let collection_id = self
            .db
            .get_collection(name)
            .unwrap()
            .unwrap()
            .collection_id()
            .to_string();
        self.merge_in(&collection_id, doc_id, cid, blocks).await
    }

    async fn merge_in(
        &self,
        collection_id: &str,
        doc_id: &str,
        cid: &str,
        blocks: &[(Cid, Vec<u8>)],
    ) -> Duration {
        let cid = Cid::try_from(cid).unwrap();
        let bytes = blocks
            .iter()
            .find(|(c, _)| *c == cid)
            .map(|(_, b)| bytes::Bytes::from(b.clone()))
            .expect("tip block shipped");
        let handler = DbMergeHandler::new(
            self.db.clone(),
            Arc::new(DefraBlockstore::new(self.store.clone(), false)),
        );
        let start = Instant::now();
        loop {
            let metadata = BlockMetadata::normal(doc_id, collection_id, CREATOR, None, false);
            match handler.handle_block(&cid, &bytes, metadata).await.unwrap() {
                MergeOutcome::Yielded => continue,
                MergeOutcome::Merged | MergeOutcome::Skipped { terminal: true, .. } => break,
                outcome => panic!("merge of {cid}: {outcome:?}"),
            }
        }
        start.elapsed()
    }

    /// #4401: creates the pieces, then the parent naming them in order.
    async fn create_pieces(&self, pieces: &[String]) -> (String, Vec<String>) {
        let input = pieces
            .iter()
            .map(|t| format!("{{text: {}}}", serde_json::to_string(t).unwrap()))
            .collect::<Vec<_>>()
            .join(", ");
        let data = self
            .gql(&format!(r#"mutation {{ add_Piece(input: [{input}]) {{ _docID text }} }}"#))
            .await;
        let rows = data["add_Piece"].as_array().unwrap();
        let mut ids = vec![String::new(); pieces.len()];
        let mut used = vec![false; pieces.len()];
        for row in rows {
            let text = row["text"].as_str().unwrap();
            let at = (0..pieces.len())
                .find(|&i| !used[i] && pieces[i] == text)
                .expect("piece returned");
            used[at] = true;
            ids[at] = row["_docID"].as_str().unwrap().to_string();
        }
        let data = self
            .gql(&format!(
                r#"mutation {{ add_Article(input: {{title: "t", chunks: {}}}) {{ _docID }} }}"#,
                serde_json::to_string(&ids).unwrap()
            ))
            .await;
        (data["add_Article"][0]["_docID"].as_str().unwrap().to_string(), ids)
    }

    async fn replace_piece(&self, id: &str, (at, length, value): &(usize, usize, String)) {
        self.gql(&format!(
            r#"mutation {{ update_Piece(docID: "{id}", input: {{replace: {{text: {{at: {at}, length: {length}, value: {}}}}}}}) {{ _docID }} }}"#,
            serde_json::to_string(value).unwrap()
        ))
        .await;
    }

    async fn piece_head(&self, id: &str) -> String {
        let data = self
            .gql(&format!(r#"query {{ Piece(docID: "{id}") {{ _version {{ cid }} }} }}"#))
            .await;
        data["Piece"][0]["_version"][0]["cid"].as_str().unwrap().to_string()
    }

    /// #4401 read of the whole field: the parent's list, then its pieces, joined in order.
    async fn read_pieces(&self, doc_id: &str) -> Vec<String> {
        let data = self
            .gql(&format!(r#"query {{ Article(docID: "{doc_id}") {{ chunks }} }}"#))
            .await;
        let ids: Vec<String> = data["Article"][0]["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let data = self
            .gql(&format!(
                r#"query {{ Piece(filter: {{_docID: {{_in: {}}}}}) {{ _docID text }} }}"#,
                serde_json::to_string(&ids).unwrap()
            ))
            .await;
        let mut by_id: rapidhash::RapidHashMap<String, String> = rapidhash::RapidHashMap::new();
        for row in data["Piece"].as_array().unwrap() {
            by_id.insert(
                row["_docID"].as_str().unwrap().to_string(),
                row["text"].as_str().unwrap().to_string(),
            );
        }
        ids.iter().map(|id| by_id.remove(id).expect("piece read")).collect()
    }

    /// The emulated local chunk index: entries keyed by parent and chunk hash,
    /// plus one reading-order key. Only changed chunks are written.
    async fn index_update(&self, doc_id: &str, new: &str) -> IndexWrite {
        let start = Instant::now();
        let chunks = split(new, &chunk_config());
        let txn = self.db.new_txn(false).await.unwrap();
        let view = txn.datastore().unwrap();
        let order_key = [INDEX_PREFIX, doc_id.as_bytes(), b"/order"].concat();
        let old: RapidHashSet<Vec<u8>> = match view.get(&order_key).await.unwrap() {
            Some(order) => order.chunks(32).map(<[u8]>::to_vec).collect(),
            None => RapidHashSet::new(),
        };
        let mut order = Vec::with_capacity(chunks.len() * 32);
        let mut current = RapidHashSet::with_capacity(chunks.len());
        let (mut puts, mut deletes, mut bytes) = (0, 0, 0);
        for chunk in &chunks {
            let hash = hex::decode(&chunk.hash).unwrap();
            order.extend_from_slice(&hash);
            if !current.insert(hash.clone()) || old.contains(&hash) {
                continue;
            }
            let key = entry_key(doc_id, &hash);
            let mut value = Vec::with_capacity(16 + chunk.text.len());
            value.extend_from_slice(&(chunk.start as u64).to_be_bytes());
            value.extend_from_slice(&(chunk.end as u64).to_be_bytes());
            value.extend_from_slice(chunk.text.as_bytes());
            bytes += key.len() + value.len();
            view.set_shared(&key, &value).await.unwrap();
            puts += 1;
        }
        for hash in old.iter().filter(|hash| !current.contains(*hash)) {
            view.delete_shared(&entry_key(doc_id, hash)).await.unwrap();
            deletes += 1;
        }
        bytes += order_key.len() + order.len();
        view.set_shared(&order_key, &order).await.unwrap();
        drop(view);
        let work = start.elapsed();
        txn.commit().await.unwrap();
        IndexWrite {
            elapsed: start.elapsed(),
            work,
            puts,
            deletes,
            bytes,
        }
    }

    /// Reads one parent's chunks from the emulated index, in reading order.
    async fn index_read(&self, doc_id: &str) -> Vec<String> {
        let txn = self.db.new_txn(true).await.unwrap();
        let view = txn.datastore().unwrap();
        let order_key = [INDEX_PREFIX, doc_id.as_bytes(), b"/order"].concat();
        let order = view.get(&order_key).await.unwrap().unwrap();
        let mut texts = Vec::with_capacity(order.len() / 32);
        for hash in order.chunks(32) {
            let value = view.get(&entry_key(doc_id, hash)).await.unwrap().unwrap();
            texts.push(String::from_utf8(value[16..].to_vec()).unwrap());
        }
        drop(view);
        txn.discard().unwrap();
        texts
    }

    /// Removes every entry of one parent from the emulated index.
    async fn index_drop(&self, doc_id: &str) {
        let txn = self.db.new_txn(false).await.unwrap();
        let view = txn.datastore().unwrap();
        let prefix = [INDEX_PREFIX, doc_id.as_bytes(), b"/"].concat();
        let mut iter = view
            .iterator(IterOptions::new().with_prefix(prefix).with_keys_only(true))
            .await
            .unwrap();
        let mut keys = Vec::new();
        while let Some(pair) = iter.next().await.unwrap() {
            keys.push(pair.key);
        }
        iter.close().await.unwrap();
        drop(iter);
        for key in keys {
            view.delete_shared(&key).await.unwrap();
        }
        drop(view);
        txn.commit().await.unwrap();
    }
}

fn entry_key(doc_id: &str, hash: &[u8]) -> Vec<u8> {
    [INDEX_PREFIX, doc_id.as_bytes(), b"/c/", hash].concat()
}

struct IndexWrite {
    elapsed: Duration,
    /// Split, diff and staged writes, without the extra commit a real index folds away.
    work: Duration,
    puts: usize,
    deletes: usize,
    bytes: usize,
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn stats(mut samples: Vec<f64>) -> Value {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let pick = |q: f64| samples[((samples.len() - 1) as f64 * q).round() as usize];
    json!({ "p50": pick(0.5), "p90": pick(0.9), "mean": samples.iter().sum::<f64>() / samples.len() as f64 })
}

fn new_blocks(
    before: &RapidHashSet<Cid>,
    after: &[(Cid, Vec<u8>)],
) -> Vec<(Cid, Vec<u8>)> {
    after
        .iter()
        .filter(|(cid, _)| !before.contains(cid))
        .cloned()
        .collect()
}

fn cid_set(blocks: &[(Cid, Vec<u8>)]) -> RapidHashSet<Cid> {
    blocks.iter().map(|(cid, _)| *cid).collect()
}

/// One writer edits one paragraph per step; a peer merges each step.
async fn edits(design: Design, paragraphs: usize, edits: usize, op_input: bool) -> Value {
    if design == Design::ChunksOnly {
        return edits_pieces(paragraphs, edits).await;
    }
    let mut rng = Rng(paragraphs as u64 * 7 + 1);
    let mut paras: Vec<Vec<String>> = (0..paragraphs).map(|_| paragraph(&mut rng)).collect();
    let mut text = body(&paras);
    let writer = Node::new(design).await;
    let peer = Node::new(design).await;
    assert_eq!(writer.collection_id, peer.collection_id);

    // Create.
    let start = Instant::now();
    let doc_id = writer.create(&text).await;
    let mut create_ms = ms(start.elapsed());
    let mut create_index = None;
    if design == Design::LocalIndex {
        let write = writer.index_update(&doc_id, &text).await;
        create_ms += ms(write.elapsed);
        create_index = Some(json!({"ms": ms(write.elapsed), "puts": write.puts, "bytes": write.bytes}));
    }
    let blocks = writer.blocks().await;
    let create_bytes: usize = blocks.iter().map(|(_, b)| b.len()).sum();
    let create_blocks = blocks.len();
    peer.put_blocks(&blocks).await;
    let tip = writer.heads(&doc_id).await.remove(0);
    let mut peer_create_ms = ms(peer.merge(&doc_id, &tip, &blocks).await);
    if design == Design::LocalIndex {
        peer_create_ms += ms(peer.index_update(&doc_id, &text).await.elapsed);
    }
    let mut known = cid_set(&blocks);
    let mut chunk_ids: RapidHashSet<String> = match design {
        Design::Collection | Design::CollectionText => writer
            .chunk_docs(&doc_id)
            .await
            .into_iter()
            .map(|(id, _, _)| id)
            .collect(),
        _ => RapidHashSet::new(),
    };

    let (mut write_ms, mut index_ms, mut merge_ms, mut peer_index_ms) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut edit_bytes, mut edit_blocks, mut chunk_merge_ms) = (Vec::new(), Vec::new(), Vec::new());
    let (mut index_puts, mut index_bytes, mut new_chunk_docs) = (Vec::new(), Vec::new(), Vec::new());
    let (mut index_work_ms, mut peer_index_work_ms) = (Vec::new(), Vec::new());
    for edit in 0..edits {
        let p = rng.below(paras.len());
        let w = rng.below(paras[p].len());
        paras[p][w] = format!("edit{edit}x");
        let next = body(&paras);
        let op = replace_op(&text, &next);

        let start = Instant::now();
        if op_input {
            writer.replace(&doc_id, &op).await;
        } else {
            writer.set_body(&doc_id, &next).await;
        }
        write_ms.push(ms(start.elapsed()));
        if design == Design::LocalIndex {
            let write = writer.index_update(&doc_id, &next).await;
            index_ms.push(ms(write.elapsed));
            index_work_ms.push(ms(write.work));
            index_puts.push((write.puts + write.deletes) as f64);
            index_bytes.push(write.bytes as f64);
        }

        let all = writer.blocks().await;
        let shipped = new_blocks(&known, &all);
        edit_bytes.push(shipped.iter().map(|(_, b)| b.len()).sum::<usize>() as f64);
        edit_blocks.push(shipped.len() as f64);
        known = cid_set(&all);

        peer.put_blocks(&shipped).await;
        let tip = writer.heads(&doc_id).await.remove(0);
        merge_ms.push(ms(peer.merge(&doc_id, &tip, &all).await));
        match design {
            Design::LocalIndex => {
                let write = peer.index_update(&doc_id, &next).await;
                peer_index_ms.push(ms(write.elapsed));
                peer_index_work_ms.push(ms(write.work));
            }
            _ => {
                // The writer also pushes each new chunk document; the peer has
                // usually built it already while merging the parent.
                let docs = writer.chunk_docs(&doc_id).await;
                let mut spent = Duration::ZERO;
                let mut fresh = 0;
                for (id, cid, _) in &docs {
                    if chunk_ids.insert(id.clone()) {
                        fresh += 1;
                        spent += peer.merge_chunk(id, cid, &all).await;
                    }
                }
                chunk_merge_ms.push(ms(spent));
                new_chunk_docs.push(fresh as f64);
            }
        }
        text = next;
    }

    // Both nodes end with the same text and chunks.
    assert_eq!(writer.body(&doc_id).await, text);
    assert_eq!(peer.body(&doc_id).await, text);
    let expected = split(&text, &chunk_config()).len();

    // Read one parent's chunks, cold-ish: 20 reads, median.
    let mut read_ms = Vec::new();
    for _ in 0..20 {
        let start = Instant::now();
        let count = match design {
            Design::LocalIndex => peer.index_read(&doc_id).await.len(),
            _ => peer.chunk_docs(&doc_id).await.len(),
        };
        read_ms.push(ms(start.elapsed()));
        assert_eq!(count, expected, "{} read", design.name());
    }

    // The cheapest GraphQL read of the parent, the floor any query surface pays.
    let mut floor_ms = Vec::new();
    for _ in 0..20 {
        let start = Instant::now();
        peer.gql(&format!(r#"query {{ Article(docID: "{doc_id}") {{ title }} }}"#))
            .await;
        floor_ms.push(ms(start.elapsed()));
    }

    // Read the whole field back.
    let mut field_ms = Vec::new();
    for _ in 0..20 {
        let start = Instant::now();
        let body = peer.body(&doc_id).await;
        field_ms.push(ms(start.elapsed()));
        assert_eq!(body.len(), text.len());
    }

    let history_bytes: usize = writer.blocks().await.iter().map(|(_, b)| b.len()).sum();
    let (ds_keys, ds_bytes) = writer.datastore_bytes().await;
    let (peer_ds_keys, peer_ds_bytes) = peer.datastore_bytes().await;

    // Delete the parent: what it writes and ships.
    let known = cid_set(&writer.blocks().await);
    let start = Instant::now();
    writer
        .gql(&format!(r#"mutation {{ delete_Article(docID: "{doc_id}") {{ _docID }} }}"#))
        .await;
    if design == Design::LocalIndex {
        writer.index_drop(&doc_id).await;
    }
    let delete_ms = ms(start.elapsed());
    let deleted = new_blocks(&known, &writer.blocks().await);
    let delete_bytes: usize = deleted.iter().map(|(_, b)| b.len()).sum();
    let result = json!({
        "bench": "edits",
        "design": design.name(),
        "op_input": op_input,
        "paragraphs": paragraphs,
        "text_bytes": text.len(),
        "chunks": expected,
        "edits": edits,
        "create": { "ms": create_ms, "bytes": create_bytes, "blocks": create_blocks, "peer_merge_ms": peer_create_ms, "index": create_index },
        "write_ms": stats(write_ms),
        "index_ms": if index_ms.is_empty() { Value::Null } else { stats(index_ms) },
        "index_work_ms": if index_work_ms.is_empty() { Value::Null } else { stats(index_work_ms) },
        "index_writes": if index_puts.is_empty() { Value::Null } else { stats(index_puts) },
        "index_bytes": if index_bytes.is_empty() { Value::Null } else { stats(index_bytes) },
        "edit_bytes": stats(edit_bytes),
        "edit_blocks": stats(edit_blocks),
        "peer_merge_ms": stats(merge_ms),
        "peer_index_ms": if peer_index_ms.is_empty() { Value::Null } else { stats(peer_index_ms) },
        "peer_index_work_ms": if peer_index_work_ms.is_empty() { Value::Null } else { stats(peer_index_work_ms) },
        "peer_chunk_merge_ms": if chunk_merge_ms.is_empty() { Value::Null } else { stats(chunk_merge_ms) },
        "new_chunk_docs": if new_chunk_docs.is_empty() { Value::Null } else { stats(new_chunk_docs) },
        "read_ms": stats(read_ms),
        "read_floor_ms": stats(floor_ms),
        "field_read_ms": stats(field_ms),
        "peer_datastore_keys": peer_ds_keys,
        "peer_datastore_bytes": peer_ds_bytes,
        "delete_ms": delete_ms,
        "delete_blocks": deleted.len(),
        "delete_bytes": delete_bytes,
        "history_bytes": history_bytes,
        "datastore_keys": ds_keys,
        "datastore_bytes": ds_bytes,
    });
    writer.db.close().await.unwrap();
    peer.db.close().await.unwrap();
    result
}

/// Two peers edit different paragraphs of one document while apart, then each
/// merges the other's edit.
async fn concurrent(design: Design, paragraphs: usize, same_chunk: bool) -> Value {
    if design == Design::ChunksOnly {
        return concurrent_pieces(paragraphs, same_chunk).await;
    }
    let mut rng = Rng(99);
    let paras: Vec<Vec<String>> = (0..paragraphs).map(|_| paragraph(&mut rng)).collect();
    let text = body(&paras);
    let a = Node::new(design).await;
    let b = Node::new(design).await;
    let doc_id = a.create(&text).await;
    let blocks = a.blocks().await;
    b.put_blocks(&blocks).await;
    b.merge(&doc_id, &a.heads(&doc_id).await.remove(0), &blocks)
        .await;
    if design == Design::LocalIndex {
        a.index_update(&doc_id, &text).await;
        b.index_update(&doc_id, &text).await;
    }

    let edit = |which: usize, marker: &str| {
        let mut paras = paras.clone();
        paras[which][0] = marker.to_string();
        body(&paras)
    };
    let text_a = edit(1, "ALPHAEDIT");
    let text_b = if same_chunk {
        let mut paras = paras.clone();
        let last = paras[1].len() - 1;
        paras[1][last] = "BRAVOEDIT.".to_string();
        body(&paras)
    } else {
        edit(paragraphs - 2, "BRAVOEDIT")
    };
    a.set_body(&doc_id, &text_a).await;
    b.set_body(&doc_id, &text_b).await;

    let blocks_a = a.blocks().await;
    let blocks_b = b.blocks().await;
    a.put_blocks(&blocks_b).await;
    b.put_blocks(&blocks_a).await;
    let tip_a = a.heads(&doc_id).await.remove(0);
    let tip_b = b.heads(&doc_id).await.remove(0);
    let mut merge_a = ms(a.merge(&doc_id, &tip_b, &blocks_b).await);
    let mut merge_b = ms(b.merge(&doc_id, &tip_a, &blocks_a).await);
    let final_a = a.body(&doc_id).await;
    let final_b = b.body(&doc_id).await;
    if design == Design::LocalIndex {
        merge_a += ms(a.index_update(&doc_id, &final_a).await.elapsed);
        merge_b += ms(b.index_update(&doc_id, &final_b).await.elapsed);
    }
    let chunks_agree = if design.has_chunk_docs() {
        let mut ca: Vec<String> = a.chunk_docs(&doc_id).await.into_iter().map(|(id, _, t)| format!("{id}:{t}")).collect();
        let mut cb: Vec<String> = b.chunk_docs(&doc_id).await.into_iter().map(|(id, _, t)| format!("{id}:{t}")).collect();
        ca.sort();
        cb.sort();
        let expected = split(&final_a, &chunk_config()).len();
        Value::Bool(ca == cb && ca.len() == expected)
    } else {
        Value::Null
    };
    let result = json!({
        "bench": "concurrent",
        "design": design.name(),
        "paragraphs": paragraphs,
        "same_chunk": same_chunk,
        "chunks_agree": chunks_agree,
        "converged": final_a == final_b,
        "kept_alpha": final_a.contains("ALPHAEDIT"),
        "kept_bravo": final_a.contains("BRAVOEDIT"),
        "merge_ms_a": merge_a,
        "merge_ms_b": merge_b,
    });
    a.db.close().await.unwrap();
    b.db.close().await.unwrap();
    result
}

/// Fresh documents of one size: write latency and replicated bytes per create.
async fn creates(design: Design, paragraphs: usize, count: usize) -> Value {
    let node = Node::new(design).await;
    let mut rng = Rng(paragraphs as u64 * 13 + 3);
    // One warm-up create, so the first commit's setup is not measured.
    let warm = body(&[paragraph(&mut rng)]);
    if design == Design::ChunksOnly {
        node.create_pieces(&pieces_of(&warm)).await;
    } else {
        node.create(&warm).await;
    }
    let mut known = cid_set(&node.blocks().await);
    let (mut write_ms, mut index_ms, mut index_work_ms, mut bytes) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..count {
        let paras: Vec<Vec<String>> = (0..paragraphs).map(|_| paragraph(&mut rng)).collect();
        let text = body(&paras);
        let start = Instant::now();
        let doc_id = if design == Design::ChunksOnly {
            node.create_pieces(&pieces_of(&text)).await.0
        } else {
            node.create(&text).await
        };
        write_ms.push(ms(start.elapsed()));
        if design == Design::LocalIndex {
            let write = node.index_update(&doc_id, &text).await;
            index_ms.push(ms(write.elapsed));
            index_work_ms.push(ms(write.work));
        }
        let all = node.blocks().await;
        bytes.push(
            new_blocks(&known, &all)
                .iter()
                .map(|(_, b)| b.len())
                .sum::<usize>() as f64,
        );
        known = cid_set(&all);
    }
    node.db.close().await.unwrap();
    json!({
        "bench": "creates",
        "design": design.name(),
        "paragraphs": paragraphs,
        "count": count,
        "write_ms": stats(write_ms),
        "index_ms": if index_ms.is_empty() { Value::Null } else { stats(index_ms) },
        "index_work_ms": if index_work_ms.is_empty() { Value::Null } else { stats(index_work_ms) },
        "bytes": stats(bytes),
    })
}

/// The text cut into pieces that cover every byte, cut where the splitter cuts.
fn pieces_of(text: &str) -> Vec<String> {
    let chunks = split(text, &chunk_config());
    let mut pieces = Vec::with_capacity(chunks.len());
    let mut from = 0;
    for (i, chunk) in chunks.iter().enumerate() {
        let to = if i + 1 == chunks.len() { text.len() } else { chunks[i + 1].start };
        if to > from {
            pieces.push(text[from..to].to_string());
            from = to;
        }
    }
    if from < text.len() {
        pieces.push(text[from..].to_string());
    }
    pieces
}

/// A one-word edit inside one piece: the replace op and the new piece text.
fn edit_piece(piece: &str, rng: &mut Rng, word: &str) -> ((usize, usize, String), String) {
    let starts: Vec<usize> = std::iter::once(0)
        .chain(piece.match_indices(' ').map(|(i, _)| i + 1))
        .filter(|&i| i < piece.len())
        .collect();
    let at = starts[rng.below(starts.len())];
    let end = piece[at..]
        .find(|c: char| c == ' ' || c == '\n')
        .map_or(piece.len(), |n| at + n);
    let next = format!("{}{}{}", &piece[..at], word, &piece[end..]);
    ((at, end - at, word.to_string()), next)
}

/// #4401 emulated: one writer edits one word of one piece per step; a peer merges each step.
async fn edits_pieces(paragraphs: usize, edits: usize) -> Value {
    let design = Design::ChunksOnly;
    let mut rng = Rng(paragraphs as u64 * 7 + 1);
    let paras: Vec<Vec<String>> = (0..paragraphs).map(|_| paragraph(&mut rng)).collect();
    let mut pieces = pieces_of(&body(&paras));
    let writer = Node::new(design).await;
    let peer = Node::new(design).await;

    let start = Instant::now();
    let (doc_id, ids) = writer.create_pieces(&pieces).await;
    let create_ms = ms(start.elapsed());
    let blocks = writer.blocks().await;
    let create_bytes: usize = blocks.iter().map(|(_, b)| b.len()).sum();
    let create_blocks = blocks.len();
    peer.put_blocks(&blocks).await;
    let start = Instant::now();
    for id in &ids {
        let head = writer.piece_head(id).await;
        peer.merge_named("Piece", id, &head, &blocks).await;
    }
    let tip = writer.heads(&doc_id).await.remove(0);
    peer.merge(&doc_id, &tip, &blocks).await;
    let peer_create_ms = ms(start.elapsed());
    let mut known = cid_set(&blocks);

    let (mut write_ms, mut merge_ms, mut edit_bytes, mut edit_blocks) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for edit in 0..edits {
        let k = rng.below(pieces.len());
        let (op, next) = edit_piece(&pieces[k], &mut rng, &format!("edit{edit}x"));
        let start = Instant::now();
        writer.replace_piece(&ids[k], &op).await;
        write_ms.push(ms(start.elapsed()));
        pieces[k] = next;

        let all = writer.blocks().await;
        let shipped = new_blocks(&known, &all);
        edit_bytes.push(shipped.iter().map(|(_, b)| b.len()).sum::<usize>() as f64);
        edit_blocks.push(shipped.len() as f64);
        known = cid_set(&all);
        peer.put_blocks(&shipped).await;
        let head = writer.piece_head(&ids[k]).await;
        merge_ms.push(ms(peer.merge_named("Piece", &ids[k], &head, &all).await));
    }
    let text: String = pieces.concat();
    assert_eq!(writer.read_pieces(&doc_id).await.concat(), text);
    assert_eq!(peer.read_pieces(&doc_id).await.concat(), text);

    // Reading every piece is both "read the chunks" and "read the field".
    let mut read_ms = Vec::new();
    for _ in 0..20 {
        let start = Instant::now();
        let n = peer.read_pieces(&doc_id).await.len();
        read_ms.push(ms(start.elapsed()));
        assert_eq!(n, pieces.len());
    }
    let mut floor_ms = Vec::new();
    for _ in 0..20 {
        let start = Instant::now();
        peer.gql(&format!(r#"query {{ Article(docID: "{doc_id}") {{ title }} }}"#))
            .await;
        floor_ms.push(ms(start.elapsed()));
    }
    let history_bytes: usize = writer.blocks().await.iter().map(|(_, b)| b.len()).sum();
    let (ds_keys, ds_bytes) = writer.datastore_bytes().await;
    let (peer_ds_keys, peer_ds_bytes) = peer.datastore_bytes().await;

    // #4400: only the parent's delete ships; pieces are removed locally.
    let known = cid_set(&writer.blocks().await);
    let start = Instant::now();
    writer
        .gql(&format!(r#"mutation {{ delete_Article(docID: "{doc_id}") {{ _docID }} }}"#))
        .await;
    let delete_ms = ms(start.elapsed());
    let deleted = new_blocks(&known, &writer.blocks().await);
    let delete_bytes: usize = deleted.iter().map(|(_, b)| b.len()).sum();
    let result = json!({
        "bench": "edits",
        "design": design.name(),
        "op_input": true,
        "paragraphs": paragraphs,
        "text_bytes": text.len(),
        "chunks": pieces.len(),
        "edits": edits,
        "create": { "ms": create_ms, "bytes": create_bytes, "blocks": create_blocks, "peer_merge_ms": peer_create_ms },
        "write_ms": stats(write_ms),
        "edit_bytes": stats(edit_bytes),
        "edit_blocks": stats(edit_blocks),
        "peer_merge_ms": stats(merge_ms),
        "read_ms": stats(read_ms.clone()),
        "read_floor_ms": stats(floor_ms),
        "field_read_ms": stats(read_ms),
        "delete_ms": delete_ms,
        "delete_blocks": deleted.len(),
        "delete_bytes": delete_bytes,
        "history_bytes": history_bytes,
        "datastore_keys": ds_keys,
        "datastore_bytes": ds_bytes,
        "peer_datastore_keys": peer_ds_keys,
        "peer_datastore_bytes": peer_ds_bytes,
    });
    writer.db.close().await.unwrap();
    peer.db.close().await.unwrap();
    result
}

/// #4401 emulated: two peers edit pieces apart, then each merges the other's piece.
async fn concurrent_pieces(paragraphs: usize, same_chunk: bool) -> Value {
    let mut rng = Rng(99);
    let paras: Vec<Vec<String>> = (0..paragraphs).map(|_| paragraph(&mut rng)).collect();
    let pieces = pieces_of(&body(&paras));
    let a = Node::new(Design::ChunksOnly).await;
    let b = Node::new(Design::ChunksOnly).await;
    let (doc_id, ids) = a.create_pieces(&pieces).await;
    let blocks = a.blocks().await;
    b.put_blocks(&blocks).await;
    for id in &ids {
        let head = a.piece_head(id).await;
        b.merge_named("Piece", id, &head, &blocks).await;
    }
    b.merge(&doc_id, &a.heads(&doc_id).await.remove(0), &blocks).await;

    let ka = 1;
    let kb = if same_chunk { 1 } else { pieces.len() - 2 };
    // A replaces the first word of its piece, B the last word of its piece.
    let first_end = pieces[ka].find(' ').unwrap();
    a.replace_piece(&ids[ka], &(0, first_end, "ALPHAEDIT".into())).await;
    let last_start = pieces[kb].trim_end().rfind(' ').unwrap() + 1;
    let last_len = pieces[kb].trim_end().len() - last_start;
    b.replace_piece(&ids[kb], &(last_start, last_len, "BRAVOEDIT.".into())).await;

    let blocks_a = a.blocks().await;
    let blocks_b = b.blocks().await;
    a.put_blocks(&blocks_b).await;
    b.put_blocks(&blocks_a).await;
    let head_a = a.piece_head(&ids[ka]).await;
    let head_b = b.piece_head(&ids[kb]).await;
    let merge_a = ms(a.merge_named("Piece", &ids[kb], &head_b, &blocks_b).await);
    let merge_b = ms(b.merge_named("Piece", &ids[ka], &head_a, &blocks_a).await);
    let final_a = a.read_pieces(&doc_id).await.concat();
    let final_b = b.read_pieces(&doc_id).await.concat();
    let result = json!({
        "bench": "concurrent",
        "design": Design::ChunksOnly.name(),
        "paragraphs": paragraphs,
        "same_chunk": same_chunk,
        "chunks_agree": final_a == final_b,
        "converged": final_a == final_b,
        "kept_alpha": final_a.contains("ALPHAEDIT"),
        "kept_bravo": final_a.contains("BRAVOEDIT"),
        "merge_ms_a": merge_a,
        "merge_ms_b": merge_b,
    });
    a.db.close().await.unwrap();
    b.db.close().await.unwrap();
    result
}

/// The splitter alone, which both designs run on every write of the text.
fn split_cost(paragraphs: usize) -> Value {
    let mut rng = Rng(5);
    let paras: Vec<Vec<String>> = (0..paragraphs).map(|_| paragraph(&mut rng)).collect();
    let text = body(&paras);
    let config = chunk_config();
    let runs = 50;
    let start = Instant::now();
    let mut chunks = 0;
    for _ in 0..runs {
        chunks = std::hint::black_box(split(&text, &config)).len();
    }
    let per = start.elapsed() / runs;
    json!({
        "bench": "split",
        "paragraphs": paragraphs,
        "text_bytes": text.len(),
        "chunks": chunks,
        "ms": ms(per),
        "mb_per_s": text.len() as f64 / per.as_secs_f64() / 1e6,
    })
}

fn env_list(name: &str, default: &[usize]) -> Vec<usize> {
    std::env::var(name)
        .map(|v| v.split(',').map(|n| n.trim().parse().unwrap()).collect())
        .unwrap_or_else(|_| default.to_vec())
}

fn main() {
    let rt = common::runtime(0);
    let sizes = env_list("CHUNK_BENCH_SIZES", &[16, 128, 1024]);
    let edit_count = env_list("CHUNK_BENCH_EDITS", &[30])[0];
    let only = std::env::var("CHUNK_BENCH_ONLY").unwrap_or_default();
    let want = |name: &str| only.is_empty() || only.split(',').any(|o| o == name);
    let designs = [Design::Collection, Design::CollectionText, Design::LocalIndex, Design::ChunksOnly];
    if want("split") {
        for &paragraphs in &sizes {
            println!("{}", split_cost(paragraphs));
        }
    }
    if want("creates") {
        for &paragraphs in &sizes {
            for design in designs {
                println!("{}", rt.block_on(creates(design, paragraphs, 15)));
            }
        }
    }
    if want("edits") {
        for &paragraphs in &sizes {
            for (design, op_input) in [
                (Design::Collection, false),
                (Design::CollectionText, false),
                (Design::CollectionText, true),
                (Design::LocalIndex, false),
                (Design::LocalIndex, true),
                (Design::ChunksOnly, true),
            ] {
                println!("{}", rt.block_on(edits(design, paragraphs, edit_count, op_input)));
            }
        }
    }
    if want("concurrent") {
        for same_chunk in [false, true] {
            for design in designs {
                println!("{}", rt.block_on(concurrent(design, 128, same_chunk)));
            }
        }
    }
}
