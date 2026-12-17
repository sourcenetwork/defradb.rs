//! The gaps in #4401 (a chunked text stored only as Text CRDT chunk documents),
//! measured on the real write and merge paths: rechunking under edits,
//! concurrent splits, and who embeds a chunk.
//!
//! Layouts:
//! - `lww_list`: #4401 as written. The parent names its pieces in an LWW list;
//!   a split moves a piece's tail into a new piece, a merge moves a small
//!   piece into its neighbour.
//! - `seq_list`: the same moves, with the list a Text CRDT of piece IDs, one per
//!   line, so list inserts and removals are operations.
//! - `pages`: nothing ever moves. A paragraph that would push a page past the
//!   limit goes into a new page, referenced by a `{{<id>}}` marker inserted
//!   where the paragraph belongs. Pages never merge.
//! - `single_text`: one Text CRDT body; chunks are cut from it on each node.
//!
//! Text is made of unique fixed-width tokens, so a final read is checked
//! token by token: lost, duplicated, resurrected after a delete, displaced.
//! Embeddings use a deterministic feature-hashing stub (768 dimensions),
//! counted and timed.
//!
//! `cargo bench -p benches --bench chunk_pieces`. CHUNK_PIECES_ONLY picks
//! sections (rechunk, concurrent, embed). Results are JSON lines on stdout.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use blockstore::{Blockstore, DefraBlockstore};
use cid::Cid;
use db::merge::DbMergeHandler;
use db::DB;
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use serde_json::{json, Value};
#[allow(unused_imports)]
use storage::corekv::{IterOptions, Reader, Writer};
use storage::{RegolithStore, RegolithStoreOptions};

mod common;

const MAX: usize = 1600;
const MIN: usize = 500;
const DIMS: usize = 768;
const TOKENS_PER_PARAGRAPH: usize = 60;
const CREATOR: &str = "did:key:z6MkchunkPiecesBench";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Layout {
    LwwList,
    SeqList,
    Pages,
    SingleText,
}

impl Layout {
    fn name(self) -> &'static str {
        match self {
            Self::LwwList => "lww_list",
            Self::SeqList => "seq_list",
            Self::Pages => "pages",
            Self::SingleText => "single_text",
        }
    }

    fn moves(self) -> bool {
        matches!(self, Self::LwwList | Self::SeqList)
    }

    fn sdl(self) -> String {
        let piece = r#"type Piece { text: String @crdt(type: "text") v: [Float32!] src: String by: String }"#;
        let vec = r#"type Vec { hash: String v: [Float32!] }"#;
        let article = match self {
            Self::LwwList => "type Article { title: String chunks: [String] }",
            Self::SeqList => r#"type Article { title: String order: String @crdt(type: "text") }"#,
            Self::Pages => "type Article { title: String root: String }",
            Self::SingleText => r#"type Article { title: String body: String @crdt(type: "text") }"#,
        };
        format!("{article}\n{piece}\n{vec}")
    }
}

/// Who applies the split and merge rules in a layout that moves text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Splitter {
    /// The node whose edit makes a piece too big or too small fixes it in that write.
    Writer,
    /// Only node 0 splits and merges, on its own edits and in a pass after it syncs.
    Leader,
}

#[derive(Clone, Copy, Debug)]
struct Setup {
    layout: Layout,
    splitter: Splitter,
    /// The writer embeds every piece it changes and stores the vector on it.
    vectors: bool,
}

impl Setup {
    fn name(&self) -> String {
        match (self.layout.moves(), self.splitter) {
            (true, Splitter::Leader) => format!("{}+leader", self.layout.name()),
            _ => self.layout.name().to_string(),
        }
    }

    fn splits_here(&self, node: &Node) -> bool {
        self.layout.moves() && (self.splitter == Splitter::Writer || node.id == 0)
    }
}

// ------------------------------------------------------------------ text

fn token(n: u64) -> String {
    format!("t{n:06}")
}

struct Tokens(u64);

impl Tokens {
    fn next(&mut self) -> String {
        self.0 += 1;
        token(self.0)
    }

    fn paragraph(&mut self) -> String {
        let words: Vec<String> = (0..TOKENS_PER_PARAGRAPH).map(|_| self.next()).collect();
        format!("{}\n\n", words.join(" "))
    }
}

fn tokens_of(text: &str) -> Vec<&str> {
    text.split(|c: char| c == ' ' || c == '\n')
        .filter(|w| w.len() == 7 && w.starts_with('t'))
        .collect()
}

/// Greedy initial cut at paragraph boundaries, each piece at most MAX.
fn cut_pieces(text: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut current = String::new();
    for paragraph in text.split_inclusive("\n\n") {
        if !current.is_empty() && current.len() + paragraph.len() > MAX {
            pieces.push(std::mem::take(&mut current));
        }
        current.push_str(paragraph);
    }
    if !current.is_empty() {
        pieces.push(current);
    }
    pieces
}

/// Where an oversize piece splits: the last paragraph boundary at or before
/// MAX, else the last space. Content-defined, so two nodes holding the same
/// text split it at the same place.
fn split_point(text: &str) -> Option<usize> {
    if text.len() <= MAX {
        return None;
    }
    let head = &text[..=MAX];
    head.match_indices("\n\n")
        .map(|(i, _)| i + 2)
        .filter(|&i| i > 0 && i <= MAX && i < text.len())
        .last()
        .or_else(|| head.rfind(' ').map(|i| i + 1))
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn text_hash(text: &str) -> String {
    format!("{:016x}", fnv(text.as_bytes()))
}

// ------------------------------------------------------------------ embedder

static EMBEDS: AtomicUsize = AtomicUsize::new(0);
static EMBED_NS: AtomicU64 = AtomicU64::new(0);

/// A deterministic stand-in model: feature hashing of tokens into 768 floats.
fn embed(text: &str) -> Vec<f32> {
    let start = Instant::now();
    let mut v = vec![0f32; DIMS];
    for word in text.split_whitespace() {
        let h = fnv(word.as_bytes());
        let i = (h % DIMS as u64) as usize;
        v[i] += if h >> 63 == 1 { 1.0 } else { -1.0 };
    }
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
    for x in &mut v {
        *x /= norm;
    }
    EMBEDS.fetch_add(1, Ordering::Relaxed);
    EMBED_NS.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
    v
}

fn embeds() -> (usize, u64) {
    (EMBEDS.load(Ordering::Relaxed), EMBED_NS.load(Ordering::Relaxed))
}

fn vector_literal(v: &[f32]) -> String {
    let parts: Vec<String> = v.iter().map(|x| format!("{x:.6}")).collect();
    format!("[{}]", parts.join(","))
}

/// A page's own text: its markers left out.
fn own_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        rest = rest[open..].find("}}").map_or("", |c| &rest[open + c + 2..]);
    }
    out.push_str(rest);
    out
}

/// The vector fields a write sets on a piece, when the writer embeds.
fn vector_fields(setup: &Setup, text: &str) -> String {
    if setup.vectors {
        let own = own_text(text);
        format!(
            ", v: {}, src: \"{}\"",
            vector_literal(&embed(&own)),
            text_hash(&own)
        )
    } else {
        String::new()
    }
}

// ------------------------------------------------------------------ node

struct Node {
    id: usize,
    db: Arc<DB>,
    store: Arc<RegolithStore>,
    runner: QueryRunner<db::LensedAutoCommitFetcher>,
    cols: RapidHashMap<String, String>,
    _dir: tempfile::TempDir,
}

impl Node {
    async fn new(id: usize, sdl: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            RegolithStore::open_with_options(dir.path(), RegolithStoreOptions::new()).unwrap(),
        );
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), sdl)
            .await
            .unwrap();
        let mut schemas = Vec::new();
        let mut cols = RapidHashMap::new();
        for name in ["Article", "Piece", "Vec"] {
            if let Some(collection) = db.get_collection(name).unwrap() {
                schemas.push(collection.schema().clone());
                cols.insert(name.to_string(), collection.collection_id().to_string());
            }
        }
        let runner = QueryRunner::new(db::LensedAutoCommitFetcher::new(db.clone()), schemas)
            .with_mutator(
                Arc::new(db::write::autocommit::AutoCommitMutator::new(db.clone()))
                    as Arc<dyn DocMutator>,
            );
        Self {
            id,
            db,
            store,
            runner,
            cols,
            _dir: dir,
        }
    }

    async fn gql(&self, request: &str) -> Value {
        let response = self.runner.execute(QueryRequest::new(request.to_string())).await;
        assert!(
            response.errors.is_empty(),
            "node {}: {:?}\n{}",
            self.id,
            response.errors,
            &request[..request.len().min(400)]
        );
        response.data.unwrap()
    }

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

    async fn put_blocks(&self, blocks: &[(Cid, Vec<u8>)]) {
        let store = DefraBlockstore::new(self.store.clone(), false);
        for (cid, bytes) in blocks {
            store.put(cid, bytes).await.unwrap();
        }
    }

    async fn merge(&self, collection: &str, doc_id: &str, cid: &str) {
        let cid = Cid::try_from(cid).unwrap();
        let store = Arc::new(DefraBlockstore::new(self.store.clone(), false));
        let bytes = bytes::Bytes::from(store.get(&cid).await.unwrap().expect("block put").to_vec());
        let handler = DbMergeHandler::new(self.db.clone(), store);
        let collection_id = self.cols[collection].clone();
        loop {
            let metadata = BlockMetadata::normal(doc_id, &collection_id, CREATOR, None, false);
            match handler.handle_block(&cid, &bytes, metadata).await.unwrap() {
                MergeOutcome::Yielded => continue,
                MergeOutcome::Merged | MergeOutcome::Skipped { .. } => break,
                outcome => panic!("node {} merge of {cid}: {outcome:?}", self.id),
            }
        }
    }

    /// Every document of a collection, deleted ones included, with its heads.
    async fn docs(&self, collection: &str) -> Vec<(String, Vec<String>)> {
        let data = self
            .gql(&format!(
                r#"query {{ {collection}(showDeleted: true) {{ _docID _version {{ cid }} }} }}"#
            ))
            .await;
        data[collection]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| {
                (
                    d["_docID"].as_str().unwrap().to_string(),
                    d["_version"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v["cid"].as_str().unwrap().to_string())
                        .collect(),
                )
            })
            .collect()
    }

    async fn heads_of(&self, collection: &str, doc_id: &str) -> Vec<String> {
        let data = self
            .gql(&format!(
                r#"query {{ {collection}(showDeleted: true, docID: "{doc_id}") {{ _version {{ cid }} }} }}"#
            ))
            .await;
        data[collection]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|d| d["_version"].as_array().unwrap().iter())
            .map(|v| v["cid"].as_str().unwrap().to_string())
            .collect()
    }

    // ---------------------------------------------------------- pieces

    async fn add_piece(&self, setup: &Setup, text: &str) -> String {
        let data = self
            .gql(&format!(
                r#"mutation {{ add_Piece(input: {{text: {}{}}}) {{ _docID }} }}"#,
                serde_json::to_string(text).unwrap(),
                vector_fields(setup, text)
            ))
            .await;
        data["add_Piece"][0]["_docID"].as_str().unwrap().to_string()
    }

    /// One text operation on a piece; the writer re-embeds the result unless
    /// its own text is what the stored vector was made from.
    async fn piece_op(&self, setup: &Setup, id: &str, at: usize, length: usize, value: &str) {
        let data = self
            .gql(&format!(r#"query {{ Piece(docID: "{id}") {{ text src }} }}"#))
            .await;
        let current = data["Piece"][0]["text"].as_str().unwrap_or("").to_string();
        let src = data["Piece"][0]["src"].as_str().map(str::to_string);
        let next = format!("{}{}{}", &current[..at], value, &current[at + length..]);
        let unchanged = src.as_deref() == Some(text_hash(&own_text(&next)).as_str());
        let setup = Setup { vectors: setup.vectors && !unchanged, ..*setup };
        let op = if length == 0 {
            format!(r#"insert: {{text: {{at: {at}, value: {}}}}}"#, serde_json::to_string(value).unwrap())
        } else if value.is_empty() {
            format!(r#"delete: {{text: {{at: {at}, length: {length}}}}}"#)
        } else {
            format!(
                r#"replace: {{text: {{at: {at}, length: {length}, value: {}}}}}"#,
                serde_json::to_string(value).unwrap()
            )
        };
        self.gql(&format!(
            r#"mutation {{ update_Piece(docID: "{id}", input: {{{op}{}}}) {{ _docID }} }}"#,
            vector_fields(&setup, &next)
        ))
        .await;
    }

    async fn piece_text(&self, id: &str) -> String {
        let data = self
            .gql(&format!(r#"query {{ Piece(docID: "{id}") {{ text }} }}"#))
            .await;
        data["Piece"][0]["text"].as_str().unwrap_or("").to_string()
    }

    /// Every live piece: ID, text and the hash its vector was made from.
    async fn live_pieces(&self) -> RapidHashMap<String, (String, Option<String>)> {
        let data = self.gql("query { Piece { _docID text src } }").await;
        let mut out = RapidHashMap::new();
        for p in data["Piece"].as_array().unwrap() {
            out.insert(
                p["_docID"].as_str().unwrap().to_string(),
                (
                    p["text"].as_str().unwrap_or("").to_string(),
                    p["src"].as_str().map(str::to_string),
                ),
            );
        }
        out
    }
}

/// Pulls everything `from` has into `to`: its blocks, then a merge of every
/// head of every document, deleted ones included.
async fn sync(from: &Node, to: &Node) {
    to.put_blocks(&from.blocks().await).await;
    for collection in ["Vec", "Piece", "Article"] {
        if !from.cols.contains_key(collection) {
            continue;
        }
        for (doc, heads) in from.docs(collection).await {
            for head in heads {
                to.merge(collection, &doc, &head).await;
            }
        }
    }
}

async fn sync_pair(a: &Node, b: &Node) {
    sync(a, b).await;
    sync(b, a).await;
}

// ------------------------------------------------------------------ the chunked document

/// How a parent's text is laid out on one node.
struct View {
    /// Pieces in reading order (for `single_text`, one pseudo-piece).
    pieces: Vec<(String, String)>,
    /// Live pieces no list or marker reaches, with their text.
    orphans: Vec<(String, String)>,
    /// List entries that name a piece twice.
    list_dups: usize,
    /// The text a reader sees.
    text: String,
}

struct Doc {
    setup: Setup,
    parent: String,
}

impl Doc {
    async fn create(node: &Node, setup: Setup, text: &str) -> Self {
        let parent = match setup.layout {
            Layout::SingleText => {
                let data = node
                    .gql(&format!(
                        r#"mutation {{ add_Article(input: {{title: "t", body: {}}}) {{ _docID }} }}"#,
                        serde_json::to_string(text).unwrap()
                    ))
                    .await;
                data["add_Article"][0]["_docID"].as_str().unwrap().to_string()
            }
            Layout::LwwList | Layout::SeqList => {
                let mut ids = Vec::new();
                for piece in cut_pieces(text) {
                    ids.push(node.add_piece(&setup, &piece).await);
                }
                let list = if setup.layout == Layout::LwwList {
                    format!("chunks: {}", serde_json::to_string(&ids).unwrap())
                } else {
                    let order: String = ids.iter().map(|id| format!("{id}\n")).collect();
                    format!("order: {}", serde_json::to_string(&order).unwrap())
                };
                let data = node
                    .gql(&format!(
                        r#"mutation {{ add_Article(input: {{title: "t", {list}}}) {{ _docID }} }}"#
                    ))
                    .await;
                data["add_Article"][0]["_docID"].as_str().unwrap().to_string()
            }
            Layout::Pages => {
                let mut markers = String::new();
                for page in cut_pieces(text) {
                    let id = node.add_piece(&setup, &page).await;
                    markers.push_str(&format!("{{{{{id}}}}}"));
                }
                let root = node.add_piece(&Setup { vectors: false, ..setup }, &markers).await;
                let data = node
                    .gql(&format!(
                        r#"mutation {{ add_Article(input: {{title: "t", root: "{root}"}}) {{ _docID }} }}"#
                    ))
                    .await;
                data["add_Article"][0]["_docID"].as_str().unwrap().to_string()
            }
        };
        Self { setup, parent }
    }

    async fn list(&self, node: &Node) -> Vec<String> {
        match self.setup.layout {
            Layout::LwwList => {
                let data = node
                    .gql(&format!(
                        r#"query {{ Article(docID: "{}") {{ chunks }} }}"#,
                        self.parent
                    ))
                    .await;
                data["Article"][0]["chunks"]
                    .as_array()
                    .map(|a| a.iter().map(|v| v.as_str().unwrap().to_string()).collect())
                    .unwrap_or_default()
            }
            Layout::SeqList => self
                .order_text(node)
                .await
                .lines()
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect(),
            _ => unreachable!(),
        }
    }

    async fn order_text(&self, node: &Node) -> String {
        let data = node
            .gql(&format!(
                r#"query {{ Article(docID: "{}") {{ order }} }}"#,
                self.parent
            ))
            .await;
        data["Article"][0]["order"].as_str().unwrap_or("").to_string()
    }

    async fn view(&self, node: &Node) -> View {
        match self.setup.layout {
            Layout::SingleText => {
                let data = node
                    .gql(&format!(
                        r#"query {{ Article(docID: "{}") {{ body }} }}"#,
                        self.parent
                    ))
                    .await;
                let text = data["Article"][0]["body"].as_str().unwrap().to_string();
                View {
                    pieces: vec![(self.parent.clone(), text.clone())],
                    orphans: Vec::new(),
                    list_dups: 0,
                    text,
                }
            }
            Layout::LwwList | Layout::SeqList => {
                let live = node.live_pieces().await;
                let list = self.list(node).await;
                let mut seen = RapidHashSet::new();
                let mut list_dups = 0;
                let mut pieces = Vec::new();
                for id in &list {
                    if !seen.insert(id.clone()) {
                        list_dups += 1;
                    }
                    if let Some((text, _)) = live.get(id) {
                        pieces.push((id.clone(), text.clone()));
                    }
                }
                let orphans = live
                    .iter()
                    .filter(|(id, _)| !seen.contains(*id))
                    .map(|(id, (text, _))| (id.clone(), text.clone()))
                    .collect();
                let text = pieces.iter().map(|(_, t)| t.as_str()).collect();
                View {
                    pieces,
                    orphans,
                    list_dups,
                    text,
                }
            }
            Layout::Pages => {
                let live = node.live_pieces().await;
                let data = node
                    .gql(&format!(
                        r#"query {{ Article(docID: "{}") {{ root }} }}"#,
                        self.parent
                    ))
                    .await;
                let root = data["Article"][0]["root"].as_str().unwrap().to_string();
                let mut pieces = Vec::new();
                let mut seen = RapidHashSet::new();
                let mut list_dups = 0;
                let text = expand(&root, &live, &mut pieces, &mut seen, &mut list_dups);
                let orphans = live
                    .iter()
                    .filter(|(id, _)| !seen.contains(*id))
                    .map(|(id, (text, _))| (id.clone(), text.clone()))
                    .collect();
                View {
                    pieces,
                    orphans,
                    list_dups,
                    text,
                }
            }
        }
    }

    /// The piece holding `token`, and where it starts in that piece.
    async fn locate(&self, node: &Node, token: &str) -> (String, String, usize) {
        let view = self.view(node).await;
        for (id, text) in view.pieces {
            if let Some(at) = text.find(token) {
                return (id, text, at);
            }
        }
        panic!("node {}: {token} not found", node.id)
    }

    /// Inserts a paragraph after the paragraph holding `after`.
    async fn insert_paragraph(&self, node: &Node, after: &str, paragraph: &str) -> Vec<(String, String)> {
        let (id, text, at) = self.locate(node, after).await;
        let pos = text[at..].find("\n\n").map_or(text.len(), |n| at + n + 2);
        let mut touched = vec![self.touch_piece(&id)];
        match self.setup.layout {
            Layout::SingleText => self.body_op(node, pos, 0, paragraph).await,
            Layout::Pages => {
                let own_len = text.len();
                if own_len + paragraph.len() > MAX {
                    let page = node.add_piece(&self.setup, paragraph).await;
                    node.piece_op(&Setup { vectors: false, ..self.setup }, &id, pos, 0, &format!("{{{{{page}}}}}"))
                        .await;
                    touched.push(("Piece".into(), page));
                } else {
                    node.piece_op(&self.setup, &id, pos, 0, paragraph).await;
                }
            }
            Layout::LwwList | Layout::SeqList => {
                // A piece this write pushes past MAX is embedded after its split, not before.
                let splits = self.setup.splits_here(node) && text.len() + paragraph.len() > MAX;
                let setup = Setup { vectors: self.setup.vectors && !splits, ..self.setup };
                node.piece_op(&setup, &id, pos, 0, paragraph).await;
                if self.setup.splits_here(node) {
                    touched.extend(self.rechunk(node, &id).await);
                }
            }
        }
        touched
    }

    /// Deletes the paragraph that starts with `first`.
    async fn delete_paragraph(&self, node: &Node, first: &str) -> Vec<(String, String)> {
        let (id, text, at) = self.locate(node, first).await;
        let end = text[at..].find("\n\n").map_or(text.len(), |n| at + n + 2);
        let mut touched = vec![self.touch_piece(&id)];
        match self.setup.layout {
            Layout::SingleText => self.body_op(node, at, end - at, "").await,
            _ => {
                node.piece_op(&self.setup, &id, at, end - at, "").await;
                if self.setup.splits_here(node) {
                    touched.extend(self.rechunk(node, &id).await);
                }
            }
        }
        touched
    }

    /// Replaces one token with another (`new` empty deletes it and its space).
    async fn replace_token(&self, node: &Node, old: &str, new: &str) -> Vec<(String, String)> {
        let (id, _, at) = self.locate(node, old).await;
        let (length, value) = if new.is_empty() { (old.len() + 1, "") } else { (old.len(), new) };
        match self.setup.layout {
            Layout::SingleText => self.body_op(node, at, length, value).await,
            _ => node.piece_op(&self.setup, &id, at, length, value).await,
        }
        vec![self.touch_piece(&id)]
    }

    /// Inserts `new` and a space right after `after`.
    async fn insert_token(&self, node: &Node, after: &str, new: &str) -> Vec<(String, String)> {
        let (id, _, at) = self.locate(node, after).await;
        let pos = at + after.len() + 1;
        let value = format!("{new} ");
        match self.setup.layout {
            Layout::SingleText => self.body_op(node, pos, 0, &value).await,
            _ => node.piece_op(&self.setup, &id, pos, 0, &value).await,
        }
        vec![self.touch_piece(&id)]
    }

    fn touch_piece(&self, id: &str) -> (String, String) {
        if self.setup.layout == Layout::SingleText {
            ("Article".into(), self.parent.clone())
        } else {
            ("Piece".into(), id.to_string())
        }
    }

    async fn body_op(&self, node: &Node, at: usize, length: usize, value: &str) {
        let op = if length == 0 {
            format!(r#"insert: {{body: {{at: {at}, value: {}}}}}"#, serde_json::to_string(value).unwrap())
        } else if value.is_empty() {
            format!(r#"delete: {{body: {{at: {at}, length: {length}}}}}"#)
        } else {
            format!(
                r#"replace: {{body: {{at: {at}, length: {length}, value: {}}}}}"#,
                serde_json::to_string(value).unwrap()
            )
        };
        node.gql(&format!(
            r#"mutation {{ update_Article(docID: "{}", input: {{{op}}}) {{ _docID }} }}"#,
            self.parent
        ))
        .await;
    }

    // ---------------------------------------------------------- moves

    /// Applies the split and merge rules to one piece; returns what it touched.
    async fn rechunk(&self, node: &Node, id: &str) -> Vec<(String, String)> {
        let mut touched = Vec::new();
        let mut current = id.to_string();
        loop {
            let text = node.piece_text(&current).await;
            if let Some(cut) = split_point(&text) {
                let tail = text[cut..].to_string();
                let new = node.add_piece(&self.setup, &tail).await;
                node.piece_op(&self.setup, &current, cut, text.len() - cut, "").await;
                self.list_insert_after(node, &current, &new).await;
                SPLITS.fetch_add(1, Ordering::Relaxed);
                touched.push(("Piece".into(), new.clone()));
                touched.push(("Article".into(), self.parent.clone()));
                current = new;
                continue;
            }
            if text.len() < MIN {
                let list = self.list(node).await;
                let Some(pos) = list.iter().position(|p| *p == current) else { break };
                let neighbour = list.get(pos + 1).cloned().map(|n| (n, true)).or_else(|| {
                    pos.checked_sub(1).map(|p| (list[p].clone(), false))
                });
                if let Some((other, next)) = neighbour {
                    let other_text = node.piece_text(&other).await;
                    if other_text.len() + text.len() <= MAX {
                        let at = if next { 0 } else { other_text.len() };
                        node.piece_op(&self.setup, &other, at, 0, &text).await;
                        node.gql(&format!(
                            r#"mutation {{ delete_Piece(docID: "{current}") {{ _docID }} }}"#
                        ))
                        .await;
                        self.list_remove(node, &current).await;
                        MERGES.fetch_add(1, Ordering::Relaxed);
                        touched.push(("Piece".into(), other));
                        touched.push(("Piece".into(), current.clone()));
                        touched.push(("Article".into(), self.parent.clone()));
                    }
                }
            }
            break;
        }
        touched
    }

    /// Splits every oversize piece and merges every small one (the leader's pass).
    async fn pass(&self, node: &Node) {
        for (id, _) in self.view(node).await.pieces {
            if node.live_pieces().await.contains_key(&id) {
                self.rechunk(node, &id).await;
            }
        }
    }

    async fn list_insert_after(&self, node: &Node, after: &str, new: &str) {
        match self.setup.layout {
            Layout::LwwList => {
                let mut list = self.list(node).await;
                let pos = list.iter().position(|p| p == after).map_or(list.len(), |p| p + 1);
                list.insert(pos, new.to_string());
                self.write_list(node, &list).await;
            }
            Layout::SeqList => {
                let order = self.order_text(node).await;
                let line = format!("{after}\n");
                let pos = order.find(&line).map_or(order.len(), |p| p + line.len());
                self.order_op(node, pos, 0, &format!("{new}\n")).await;
            }
            _ => unreachable!(),
        }
        LIST_WRITES.fetch_add(1, Ordering::Relaxed);
    }

    async fn list_remove(&self, node: &Node, id: &str) {
        match self.setup.layout {
            Layout::LwwList => {
                let list: Vec<String> = self.list(node).await.into_iter().filter(|p| p != id).collect();
                self.write_list(node, &list).await;
            }
            Layout::SeqList => {
                let order = self.order_text(node).await;
                let line = format!("{id}\n");
                if let Some(pos) = order.find(&line) {
                    self.order_op(node, pos, line.len(), "").await;
                }
            }
            _ => unreachable!(),
        }
        LIST_WRITES.fetch_add(1, Ordering::Relaxed);
    }

    async fn write_list(&self, node: &Node, list: &[String]) {
        node.gql(&format!(
            r#"mutation {{ update_Article(docID: "{}", input: {{chunks: {}}}) {{ _docID }} }}"#,
            self.parent,
            serde_json::to_string(list).unwrap()
        ))
        .await;
    }

    async fn order_op(&self, node: &Node, at: usize, length: usize, value: &str) {
        let op = if length == 0 {
            format!(r#"insert: {{order: {{at: {at}, value: {}}}}}"#, serde_json::to_string(value).unwrap())
        } else {
            format!(r#"delete: {{order: {{at: {at}, length: {length}}}}}"#)
        };
        node.gql(&format!(
            r#"mutation {{ update_Article(docID: "{}", input: {{{op}}}) {{ _docID }} }}"#,
            self.parent
        ))
        .await;
    }
}

static SPLITS: AtomicUsize = AtomicUsize::new(0);
static MERGES: AtomicUsize = AtomicUsize::new(0);
static LIST_WRITES: AtomicUsize = AtomicUsize::new(0);

fn expand(
    id: &str,
    live: &RapidHashMap<String, (String, Option<String>)>,
    pieces: &mut Vec<(String, String)>,
    seen: &mut RapidHashSet<String>,
    dups: &mut usize,
) -> String {
    if !seen.insert(id.to_string()) {
        *dups += 1;
    }
    let Some((text, _)) = live.get(id) else { return String::new() };
    pieces.push((id.to_string(), text.clone()));
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let close = rest[open..].find("}}").map(|c| open + c).expect("closed marker");
        let child = &rest[open + 2..close];
        out.push_str(&expand(child, live, pieces, seen, dups));
        rest = &rest[close + 2..];
    }
    out.push_str(rest);
    out
}

/// Logical chunks of a whole text, as the local index would cut them.
fn chunk_hashes(text: &str) -> RapidHashSet<String> {
    let config = db::chunk::split::ChunkConfig::new(
        db::chunk::split::SplitterVersion::CURRENT.number(),
        MAX,
        0,
    )
    .unwrap();
    db::chunk::split::split(text, &config)
        .into_iter()
        .map(|c| c.hash)
        .collect()
}

// ------------------------------------------------------------------ checks

#[derive(Default)]
struct Oracle {
    present: RapidHashSet<String>,
    deleted: RapidHashSet<String>,
    /// Inserted single tokens and the token they were meant to follow.
    after: Vec<(String, String)>,
}

impl Oracle {
    fn from_text(text: &str) -> Self {
        Self {
            present: tokens_of(text).into_iter().map(str::to_string).collect(),
            ..Default::default()
        }
    }

    fn add_text(&mut self, text: &str) {
        for t in tokens_of(text) {
            self.present.insert(t.to_string());
        }
    }

    fn remove_text(&mut self, text: &str) {
        for t in tokens_of(text) {
            self.present.remove(t);
            self.deleted.insert(t.to_string());
        }
    }

    fn check(&self, view: &View) -> Value {
        let mut counts: RapidHashMap<&str, usize> = RapidHashMap::new();
        let words = tokens_of(&view.text);
        for t in &words {
            *counts.entry(t).or_default() += 1;
        }
        let lost: Vec<&String> = self.present.iter().filter(|t| !counts.contains_key(t.as_str())).collect();
        let duplicated = counts.values().filter(|&&n| n > 1).count();
        let resurrected = self.deleted.iter().filter(|t| counts.contains_key(t.as_str())).count();
        let mut displaced = 0;
        for (new, after) in &self.after {
            if let Some(i) = words.iter().position(|w| w == new) {
                if i == 0 || words[i - 1] != after {
                    displaced += 1;
                }
            }
        }
        let orphan_tokens: usize = view.orphans.iter().map(|(_, t)| tokens_of(t).len()).sum();
        let lost_in_orphans = lost
            .iter()
            .filter(|t| view.orphans.iter().any(|(_, o)| o.contains(t.as_str())))
            .count();
        json!({
            "lost": lost.len(),
            "lost_in_orphans": lost_in_orphans,
            "duplicated": duplicated,
            "resurrected": resurrected,
            "displaced": displaced,
            "orphan_pieces": view.orphans.len(),
            "orphan_tokens": orphan_tokens,
            "list_dups": view.list_dups,
            "pieces": view.pieces.len(),
            "oversize": view.pieces.iter().filter(|(_, t)| t.len() > MAX).count(),
            "undersize": view.pieces.iter().filter(|(_, t)| t.len() < MIN).count(),
        })
    }
}

fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}

// ------------------------------------------------------------------ 1. rechunking

fn new_blocks(before: &RapidHashSet<Cid>, after: &[(Cid, Vec<u8>)]) -> (usize, usize) {
    let fresh: Vec<_> = after.iter().filter(|(c, _)| !before.contains(c)).collect();
    (fresh.iter().map(|(_, b)| b.len()).sum(), fresh.len())
}

async fn rechunk(setup: Setup, paragraphs: usize, edits: usize) -> Value {
    let mut tokens = Tokens(0);
    let text: String = (0..paragraphs).map(|_| tokens.paragraph()).collect();
    let writer = Node::new(0, &setup.layout.sdl()).await;
    let peer = Node::new(1, &setup.layout.sdl()).await;
    let doc = Doc::create(&writer, setup, &text).await;
    sync(&writer, &peer).await;
    let mut known: RapidHashSet<Cid> = writer.blocks().await.into_iter().map(|(c, _)| c).collect();
    let mut oracle = Oracle::from_text(&text);
    let mut chunks_before = chunk_hashes(&doc.view(&writer).await.text);
    let mut rng: u64 = paragraphs as u64 * 31 + 7;
    let mut next = |n: usize| {
        rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((rng >> 33) % n as u64) as usize
    };

    let mut rows = Vec::new();
    for edit in 0..edits {
        let view = doc.view(&writer).await;
        let words = tokens_of(&view.text);
        let paragraph_starts: Vec<&str> = view
            .text
            .split("\n\n")
            .filter_map(|p| tokens_of(p).first().copied())
            .collect();
        let kind = ["grow", "shrink", "word"][edit % 3];
        let (s0, m0, l0) = (
            SPLITS.load(Ordering::Relaxed),
            MERGES.load(Ordering::Relaxed),
            LIST_WRITES.load(Ordering::Relaxed),
        );
        let (e0, ns0) = embeds();
        let start = Instant::now();
        let touched = match kind {
            "grow" => {
                let after = words[next(words.len())].to_string();
                let paragraph = tokens.paragraph();
                oracle.add_text(&paragraph);
                doc.insert_paragraph(&writer, &after, &paragraph).await
            }
            "shrink" => {
                let first = paragraph_starts[next(paragraph_starts.len())].to_string();
                let (_, text, at) = doc.locate(&writer, &first).await;
                let end = text[at..].find("\n\n").map_or(text.len(), |n| at + n + 2);
                oracle.remove_text(&text[at..end]);
                doc.delete_paragraph(&writer, &first).await
            }
            _ => {
                let old = words[next(words.len())].to_string();
                let new = tokens.next();
                oracle.remove_text(&old);
                oracle.add_text(&new);
                doc.replace_token(&writer, &old, &new).await
            }
        };
        let write_ms = start.elapsed().as_secs_f64() * 1e3;
        let (e1, ns1) = embeds();
        let all = writer.blocks().await;
        let (bytes, blocks) = new_blocks(&known, &all);
        peer.put_blocks(&all).await;
        known = all.into_iter().map(|(c, _)| c).collect();
        let start = Instant::now();
        let mut merged = RapidHashSet::new();
        for (collection, id) in &touched {
            if !merged.insert((collection.clone(), id.clone())) {
                continue;
            }
            for head in writer.heads_of(collection, id).await {
                peer.merge(collection, id, &head).await;
            }
        }
        let merge_ms = start.elapsed().as_secs_f64() * 1e3;
        // Logical chunks a node that cuts the whole text would re-embed.
        let chunks_after = chunk_hashes(&doc.view(&writer).await.text);
        let changed_chunks = chunks_after.difference(&chunks_before).count();
        chunks_before = chunks_after;
        rows.push(json!({
            "kind": kind,
            "bytes": bytes,
            "blocks": blocks,
            "splits": SPLITS.load(Ordering::Relaxed) - s0,
            "merges": MERGES.load(Ordering::Relaxed) - m0,
            "list_writes": LIST_WRITES.load(Ordering::Relaxed) - l0,
            "writer_embeds": e1 - e0,
            "embed_ms": ms(ns1 - ns0),
            "changed_logical_chunks": changed_chunks,
            "write_ms": write_ms,
            "peer_merge_ms": merge_ms,
            "docs_touched": merged.len(),
        }));
    }
    let wv = doc.view(&writer).await;
    let pv = doc.view(&peer).await;
    let check = oracle.check(&wv);
    json!({
        "bench": "rechunk",
        "setup": setup.name(),
        "vectors": setup.vectors,
        "paragraphs": paragraphs,
        "edits": edits,
        "converged": wv.text == pv.text,
        "check": check,
        "rows": rows,
    })
}

// ------------------------------------------------------------------ 2. concurrent splits

#[derive(Clone, Copy, Debug)]
enum Scenario {
    /// Both nodes add a paragraph at the end of the same full piece.
    SplitSplitEnd,
    /// Both add paragraphs inside the same full piece, so their tails overlap.
    SplitSplitOverlap,
    /// One node's split moves a tail while the other edits words in that tail.
    SplitVsEdit,
    /// One node merges a small piece away while the other inserts a word into it.
    MergeVsInsert,
    /// A piece arrives oversize (its writer does not split); both nodes then split it the same way.
    NoticeSplit,
}

impl Scenario {
    fn name(self) -> &'static str {
        match self {
            Self::SplitSplitEnd => "split_split_end",
            Self::SplitSplitOverlap => "split_split_overlap",
            Self::SplitVsEdit => "split_vs_edit",
            Self::MergeVsInsert => "merge_vs_insert",
            Self::NoticeSplit => "notice_split",
        }
    }
}

/// Paragraph `i`'s first token in the initial text (12 paragraphs, 3 per piece).
fn first_of(i: usize) -> String {
    token((i * TOKENS_PER_PARAGRAPH + 1) as u64)
}

fn last_of(i: usize) -> String {
    token(((i + 1) * TOKENS_PER_PARAGRAPH) as u64)
}

async fn concurrent(setup: Setup, scenario: Scenario) -> Value {
    let mut tokens = Tokens(0);
    let text: String = (0..12).map(|_| tokens.paragraph()).collect();
    let a = Node::new(0, &setup.layout.sdl()).await;
    let b = Node::new(1, &setup.layout.sdl()).await;
    let doc = Doc::create(&a, setup, &text).await;
    sync(&a, &b).await;
    let mut oracle = Oracle::from_text(&text);
    // Piece 1 holds paragraphs 3, 4, 5; piece 2 holds 6, 7, 8.
    match scenario {
        Scenario::SplitSplitEnd => {
            let pa = tokens.paragraph();
            let pb = tokens.paragraph();
            oracle.add_text(&pa);
            oracle.add_text(&pb);
            doc.insert_paragraph(&a, &last_of(5), &pa).await;
            doc.insert_paragraph(&b, &last_of(5), &pb).await;
        }
        Scenario::SplitSplitOverlap => {
            let pa = tokens.paragraph();
            let pb1 = tokens.paragraph();
            let pb2 = tokens.paragraph();
            for p in [&pa, &pb1, &pb2] {
                oracle.add_text(p);
            }
            doc.insert_paragraph(&a, &last_of(3), &pa).await;
            let both = format!("{pb1}{pb2}");
            doc.insert_paragraph(&b, &last_of(3), &both).await;
        }
        Scenario::SplitVsEdit => {
            let pa = tokens.paragraph();
            oracle.add_text(&pa);
            doc.insert_paragraph(&a, &last_of(3), &pa).await;
            // B deletes a word of paragraph 5 and inserts one after another.
            let gone = token((5 * TOKENS_PER_PARAGRAPH + 10) as u64);
            oracle.remove_text(&gone);
            doc.replace_token(&b, &gone, "").await;
            let anchor = token((5 * TOKENS_PER_PARAGRAPH + 30) as u64);
            let new = tokens.next();
            oracle.add_text(&new);
            oracle.after.push((new.clone(), anchor.clone()));
            doc.insert_token(&b, &anchor, &new).await;
        }
        Scenario::MergeVsInsert => {
            // A deletes paragraphs 9, 6 and 7: piece 2 keeps only 8 and merges into piece 3.
            for p in [9, 6, 7] {
                let first = first_of(p);
                let (_, text, at) = doc.locate(&a, &first).await;
                let end = text[at..].find("\n\n").map_or(text.len(), |n| at + n + 2);
                oracle.remove_text(&text[at..end]);
                doc.delete_paragraph(&a, &first).await;
            }
            let anchor = token((8 * TOKENS_PER_PARAGRAPH + 20) as u64);
            let new = tokens.next();
            oracle.add_text(&new);
            oracle.after.push((new.clone(), anchor.clone()));
            doc.insert_token(&b, &anchor, &new).await;
        }
        Scenario::NoticeSplit => {
            let paragraph = tokens.paragraph();
            oracle.add_text(&paragraph);
            let no_split = Doc {
                setup: Setup { splitter: Splitter::Leader, ..setup },
                parent: doc.parent.clone(),
            };
            no_split.insert_paragraph(&b, &last_of(5), &paragraph).await;
            sync_pair(&a, &b).await;
            for node in [&a, &b] {
                if setup.splits_here(node) {
                    doc.pass(node).await;
                }
            }
        }
    }
    sync_pair(&a, &b).await;
    if setup.splitter == Splitter::Leader && setup.layout.moves() {
        doc.pass(&a).await;
        sync_pair(&a, &b).await;
    }
    sync_pair(&a, &b).await;
    let va = doc.view(&a).await;
    let vb = doc.view(&b).await;
    json!({
        "bench": "concurrent",
        "setup": setup.name(),
        "scenario": scenario.name(),
        "converged": va.text == vb.text,
        "a": oracle.check(&va),
        "b": oracle.check(&vb),
    })
}

// ------------------------------------------------------------------ 3. who embeds

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Policy {
    /// The writer embeds what it writes; nobody fixes a merge.
    Writer,
    /// The writer embeds; every node with a model re-embeds a stale piece and publishes it.
    AnyNode,
    /// The writer embeds; only the piece's designated node re-embeds a stale piece.
    Designated,
    /// As `Designated`, with the designated node of the edited piece offline for two rounds.
    DesignatedOffline,
    /// Vectors live in a content-addressed `Vec` collection keyed by text hash;
    /// a node that finds none for a piece's text embeds and publishes it.
    Cache,
    /// Nothing replicates; every node embeds every text it holds.
    Local,
}

impl Policy {
    fn name(self) -> &'static str {
        match self {
            Self::Writer => "writer",
            Self::AnyNode => "any_node",
            Self::Designated => "designated",
            Self::DesignatedOffline => "designated_offline",
            Self::Cache => "cache",
            Self::Local => "local",
        }
    }

    fn writer_embeds(self) -> bool {
        matches!(self, Self::Writer | Self::AnyNode | Self::Designated | Self::DesignatedOffline)
    }
}

#[derive(Clone, Copy, Debug)]
enum EmbedCase {
    PlainSplit,
    ConcurrentEdits,
    ConcurrentSplits,
}

impl EmbedCase {
    fn name(self) -> &'static str {
        match self {
            Self::PlainSplit => "plain_split",
            Self::ConcurrentEdits => "concurrent_edits",
            Self::ConcurrentSplits => "concurrent_splits",
        }
    }
}

const NODES: usize = 5;

/// What a node does about vectors after it syncs; returns the embeddings it made.
async fn act(policy: Policy, node: &Node, doc: &Doc, local: &mut RapidHashSet<String>) -> usize {
    let view = doc.view(node).await;
    let live = node.live_pieces().await;
    let mut made = 0;
    for (id, text) in &view.pieces {
        let hash = text_hash(text);
        match policy {
            Policy::Writer => {}
            Policy::AnyNode | Policy::Designated | Policy::DesignatedOffline => {
                let stale = live.get(id).and_then(|(_, src)| src.clone()) != Some(hash.clone());
                let mine = policy == Policy::AnyNode
                    || (fnv(id.as_bytes()) % NODES as u64) as usize == node.id;
                if stale && mine {
                    node.gql(&format!(
                        r#"mutation {{ update_Piece(docID: "{id}", input: {{v: {}, src: "{hash}"}}) {{ _docID }} }}"#,
                        vector_literal(&embed(text))
                    ))
                    .await;
                    made += 1;
                }
            }
            Policy::Cache => {
                let data = node
                    .gql(&format!(r#"query {{ Vec(filter: {{hash: {{_eq: "{hash}"}}}}) {{ _docID }} }}"#))
                    .await;
                if data["Vec"].as_array().unwrap().is_empty() {
                    node.gql(&format!(
                        r#"mutation {{ add_Vec(input: {{hash: "{hash}", v: {}}}) {{ _docID }} }}"#,
                        vector_literal(&embed(text))
                    ))
                    .await;
                    made += 1;
                }
            }
            Policy::Local => {
                if local.insert(hash) {
                    embed(text);
                    made += 1;
                }
            }
        }
    }
    made
}

/// Pieces whose vector, as this node can see it, was not made from their current text.
async fn stale(policy: Policy, node: &Node, doc: &Doc, local: &RapidHashSet<String>) -> usize {
    let view = doc.view(node).await;
    let live = node.live_pieces().await;
    let mut count = 0;
    for (id, text) in &view.pieces {
        let hash = text_hash(text);
        let fresh = match policy {
            Policy::Writer | Policy::AnyNode | Policy::Designated | Policy::DesignatedOffline => {
                live.get(id).and_then(|(_, src)| src.clone()) == Some(hash)
            }
            Policy::Cache => {
                let data = node
                    .gql(&format!(r#"query {{ Vec(filter: {{hash: {{_eq: "{hash}"}}}}) {{ _docID }} }}"#))
                    .await;
                !data["Vec"].as_array().unwrap().is_empty()
            }
            Policy::Local => local.contains(&hash),
        };
        count += usize::from(!fresh);
    }
    count
}

async fn who_embeds(policy: Policy, case: EmbedCase, interleaved: bool) -> Value {
    let setup = Setup {
        layout: Layout::SeqList,
        splitter: Splitter::Writer,
        vectors: policy.writer_embeds(),
    };
    let mut nodes = Vec::new();
    for id in 0..NODES {
        nodes.push(Node::new(id, &setup.layout.sdl()).await);
    }
    let mut tokens = Tokens(0);
    let text: String = (0..12).map(|_| tokens.paragraph()).collect();
    let doc = Doc::create(&nodes[0], setup, &text).await;
    let mut locals: Vec<RapidHashSet<String>> = vec![RapidHashSet::new(); NODES];
    for n in 1..NODES {
        sync(&nodes[0], &nodes[n]).await;
    }
    // Everyone starts with fresh vectors.
    for n in 0..NODES {
        act(policy, &nodes[n], &doc, &mut locals[n]).await;
        if policy == Policy::Cache {
            for m in 0..NODES {
                if m != n {
                    sync(&nodes[n], &nodes[m]).await;
                }
            }
        }
    }
    let before_blocks: RapidHashSet<Cid> = {
        let mut set = RapidHashSet::new();
        for n in &nodes {
            set.extend(n.blocks().await.into_iter().map(|(c, _)| c));
        }
        set
    };
    let piece_one = doc.locate(&nodes[0], &first_of(3)).await.0;
    let designated = (fnv(piece_one.as_bytes()) % NODES as u64) as usize;
    let offline = (policy == Policy::DesignatedOffline).then_some(designated);
    // The writers are never the edited piece's designated node, so its re-embedding is visible.
    let pick: Vec<usize> = (0..NODES).filter(|&n| n != designated).take(2).collect();
    let (wa, wb) = (pick[0], pick[1]);
    let (e0, ns0) = embeds();
    let writers: Vec<usize> = match case {
        EmbedCase::PlainSplit => {
            let p = tokens.paragraph();
            doc.insert_paragraph(&nodes[wa], &last_of(5), &p).await;
            vec![wa]
        }
        EmbedCase::ConcurrentEdits => {
            let x = tokens.next();
            let y = tokens.next();
            doc.replace_token(&nodes[wa], &token((3 * TOKENS_PER_PARAGRAPH + 5) as u64), &x).await;
            doc.replace_token(&nodes[wb], &token((5 * TOKENS_PER_PARAGRAPH + 5) as u64), &y).await;
            vec![wa, wb]
        }
        EmbedCase::ConcurrentSplits => {
            let pa = tokens.paragraph();
            let pb = tokens.paragraph();
            doc.insert_paragraph(&nodes[wa], &last_of(5), &pa).await;
            doc.insert_paragraph(&nodes[wb], &last_of(5), &pb).await;
            vec![wa, wb]
        }
    };
    // A writer under the cache or local policy embeds its own write as it makes it.
    if matches!(policy, Policy::Cache | Policy::Local) {
        for &w in &writers {
            act(policy, &nodes[w], &doc, &mut locals[w]).await;
        }
    }
    let writer_embeds = embeds().0 - e0;
    let mut stale_by_round = Vec::new();
    let mut per_node = vec![0usize; NODES];
    let mut fresh_round = Value::Null;
    for round in 1..=4 {
        let up = |n: usize| offline != Some(n) || round > 2;
        if interleaved {
            for n in (0..NODES).filter(|&n| up(n)) {
                for m in (0..NODES).filter(|&m| m != n && up(m)) {
                    sync(&nodes[m], &nodes[n]).await;
                }
                per_node[n] += act(policy, &nodes[n], &doc, &mut locals[n]).await;
            }
        } else {
            for n in (0..NODES).filter(|&n| up(n)) {
                for m in (0..NODES).filter(|&m| m != n && up(m)) {
                    sync(&nodes[m], &nodes[n]).await;
                }
            }
            for n in (0..NODES).filter(|&n| up(n)) {
                per_node[n] += act(policy, &nodes[n], &doc, &mut locals[n]).await;
            }
        }
        // Let the round's publications land before counting.
        for n in (0..NODES).filter(|&n| up(n)) {
            for m in (0..NODES).filter(|&m| m != n && up(m)) {
                sync(&nodes[m], &nodes[n]).await;
            }
        }
        let mut total = 0;
        for n in 0..NODES {
            total += stale(policy, &nodes[n], &doc, &locals[n]).await;
        }
        stale_by_round.push(total);
        if total == 0 && fresh_round.is_null() {
            fresh_round = json!(round);
        }
    }
    let (e1, ns1) = embeds();
    let mut after_blocks = RapidHashSet::new();
    let mut new_block_copies = 0usize;
    let mut new_bytes_distinct = 0usize;
    for n in &nodes {
        for (cid, bytes) in n.blocks().await {
            if before_blocks.contains(&cid) {
                continue;
            }
            new_block_copies += 1;
            if after_blocks.insert(cid) {
                new_bytes_distinct += bytes.len();
            }
        }
    }
    let texts: RapidHashSet<String> = {
        let mut set = RapidHashSet::new();
        for n in &nodes {
            set.insert(doc.view(n).await.text);
        }
        set
    };
    json!({
        "bench": "embed",
        "policy": policy.name(),
        "case": case.name(),
        "interleaved": interleaved,
        "nodes": NODES,
        "offline_node": offline,
        "edited_piece_designated": designated,
        "writers": writers,
        "converged": texts.len() == 1,
        "embeds_total": e1 - e0,
        "embeds_by_writers": writer_embeds,
        "embeds_after_merge": per_node,
        "embed_ms": ms(ns1 - ns0),
        "stale_pieces_by_round": stale_by_round,
        "fresh_after_round": fresh_round,
        "new_blocks_distinct": after_blocks.len(),
        "new_block_copies": new_block_copies,
        "new_bytes_distinct": new_bytes_distinct,
    })
}

// ------------------------------------------------------------------ main

fn main() {
    let rt = common::runtime(0);
    let only = std::env::var("CHUNK_PIECES_ONLY").unwrap_or_default();
    let want = |name: &str| only.is_empty() || only.split(',').any(|o| o == name);
    let sizes: Vec<usize> = std::env::var("CHUNK_PIECES_SIZES")
        .map(|v| v.split(',').map(|n| n.trim().parse().unwrap()).collect())
        .unwrap_or_else(|_| vec![128, 1024]);
    let edits: usize = std::env::var("CHUNK_PIECES_EDITS")
        .map(|v| v.parse().unwrap())
        .unwrap_or(45);
    rt.block_on(async {
        if want("rechunk") {
            for &paragraphs in &sizes {
                for layout in [Layout::LwwList, Layout::SeqList, Layout::Pages, Layout::SingleText] {
                    for vectors in [false, true] {
                        if vectors && layout == Layout::SingleText {
                            continue;
                        }
                        let setup = Setup {
                            layout,
                            splitter: Splitter::Writer,
                            vectors,
                        };
                        println!("{}", rechunk(setup, paragraphs, edits).await);
                    }
                }
            }
        }
        if want("concurrent") {
            let setups = [
                Setup { layout: Layout::LwwList, splitter: Splitter::Writer, vectors: false },
                Setup { layout: Layout::SeqList, splitter: Splitter::Writer, vectors: false },
                Setup { layout: Layout::SeqList, splitter: Splitter::Leader, vectors: false },
                Setup { layout: Layout::Pages, splitter: Splitter::Writer, vectors: false },
                Setup { layout: Layout::SingleText, splitter: Splitter::Writer, vectors: false },
            ];
            for scenario in [
                Scenario::SplitSplitEnd,
                Scenario::SplitSplitOverlap,
                Scenario::SplitVsEdit,
                Scenario::MergeVsInsert,
                Scenario::NoticeSplit,
            ] {
                for setup in setups {
                    println!("{}", concurrent(setup, scenario).await);
                }
            }
        }
        if want("embed") {
            for case in [EmbedCase::PlainSplit, EmbedCase::ConcurrentEdits, EmbedCase::ConcurrentSplits] {
                for policy in [
                    Policy::Writer,
                    Policy::AnyNode,
                    Policy::Designated,
                    Policy::DesignatedOffline,
                    Policy::Cache,
                    Policy::Local,
                ] {
                    for interleaved in [false, true] {
                        if interleaved && !matches!(policy, Policy::AnyNode | Policy::Cache) {
                            continue;
                        }
                        println!("{}", who_embeds(policy, case, interleaved).await);
                    }
                }
            }
        }
    });
}
