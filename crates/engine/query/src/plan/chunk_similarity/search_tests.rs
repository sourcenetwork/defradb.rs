//! The routed search against a fake index whose chunks come nearest first.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chunk_split::hash::text_hash;
use chunk_split::split::{split, ChunkConfig, Cutters};
use defra_core::vector::Metric;
use document::{DocID, Document, NormalValue};
use schema::{CType, ChunkedField, CollectionBuilder, FieldDescription, FieldKind, ScalarKind};

use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};

use super::{ChunkSearch, ParentCheck, Searched};
use crate::access_hooks::{AppReadCheck, ReadRequest, ReadValidator};
use crate::doc_stream::{DocStream, VecStream};
use crate::error::{QueryError, Result};
use crate::fetcher::{
    DocFetcher, FetchByIdsResult, IndexEntryValues, VectorCandidates, VectorSearchOptions,
};
use crate::plan::chunk_parent::chunk_cutter;
use crate::plan::chunk_similarity::listed::{best_scores, Wanted, REST_CHUNKS};
use crate::plan::chunk_similarity::target::{ChunkTarget, Reads};
use crate::plan::chunk_similarity::widen::GaveUp;
use crate::plan::scan::MAX_VECTOR_CANDIDATES;

const PARENTS: &str = "Article";
const CHUNKS: &str = "Article__body_chunk";

/// One chunk in the index, nearest first by position.
#[derive(Clone)]
struct IndexedChunk {
    parent: &'static str,
    text: String,
    /// Whether the parent's current text holds it.
    listed: bool,
    /// Whether its hash matches its text.
    honest: bool,
    /// Whether the vector index returns it; an approximate index can miss one.
    indexed: bool,
    /// Its vector: its similarity to the query vector `[1, 0]`.
    nearness: f64,
}

fn chunk(parent: &'static str, nearness: f64) -> IndexedChunk {
    IndexedChunk {
        parent,
        // Long enough that the splitter never packs two into one chunk.
        text: format!("{parent} chunk at {nearness}, a paragraph of its own here."),
        listed: true,
        honest: true,
        indexed: true,
        nearness,
    }
}

fn superseded(parent: &'static str, nearness: f64) -> IndexedChunk {
    IndexedChunk {
        listed: false,
        ..chunk(parent, nearness)
    }
}

fn missed(parent: &'static str, nearness: f64) -> IndexedChunk {
    IndexedChunk {
        indexed: false,
        ..chunk(parent, nearness)
    }
}

fn forged(parent: &'static str, nearness: f64) -> IndexedChunk {
    IndexedChunk {
        honest: false,
        ..chunk(parent, nearness)
    }
}

/// Another stored chunk with `of`'s text, so its hash, but a vector of its own.
fn copy_of(of: &IndexedChunk, nearness: f64) -> IndexedChunk {
    IndexedChunk {
        nearness,
        ..of.clone()
    }
}

/// How the fake finds a page's chunks.
#[derive(Clone, Copy, PartialEq)]
enum Lookup {
    /// No `[_sourceID, hash, sourceCID]` index: a read of every chunk.
    FieldValue,
    /// One read of the `[_sourceID, hash, sourceCID]` entries of every parent on the page.
    Entries,
    /// An index whose entries this fetcher can't read: a read of every chunk.
    NoEntries,
}

struct Index {
    chunks: Vec<IndexedChunk>,
    lookup: Lookup,
    deleted: Vec<&'static str>,
    searches: AtomicUsize,
    widest: AtomicUsize,
    entry_limit: AtomicUsize,
    scope: bool,
    /// How many searches excluded short IDs.
    scoped: AtomicUsize,
    /// How many times a whole chunk collection was read.
    full_reads: AtomicUsize,
    /// Whether a chunk read fails after its first chunk.
    fails: bool,
    closed: Arc<AtomicBool>,
}

impl Index {
    fn new(chunks: Vec<IndexedChunk>) -> Self {
        Self {
            chunks,
            lookup: Lookup::FieldValue,
            deleted: Vec::new(),
            searches: AtomicUsize::new(0),
            widest: AtomicUsize::new(0),
            entry_limit: AtomicUsize::new(0),
            scope: false,
            scoped: AtomicUsize::new(0),
            full_reads: AtomicUsize::new(0),
            fails: false,
            closed: Arc::new(AtomicBool::new(false)),
        }
    }

    fn chunk_doc(&self, short_id: u64) -> Document {
        let indexed = &self.chunks[short_id as usize];
        let mut doc = Document::with_id(
            DocID::new_v0_from_seed(&format!("chunk {short_id}")),
            loose(&["_sourceID", "text", "hash", "v"]),
        );
        let text = self.stored_text(indexed);
        let hash = match indexed.honest {
            true => text_hash(&text),
            false => text_hash("other text"),
        };
        let set = [
            ("_sourceID", NormalValue::String(parent_id(indexed.parent))),
            ("text", NormalValue::String(text)),
            ("hash", NormalValue::String(hash)),
            (
                "v",
                NormalValue::Float64Array(vec![indexed.nearness, 1.0 - indexed.nearness]),
            ),
        ];
        for (field, value) in set {
            doc.set(field, value).unwrap();
        }
        doc
    }

    fn parent_doc(&self, id: &str) -> Option<Document> {
        let name = self
            .chunks
            .iter()
            .map(|chunk| chunk.parent)
            .find(|parent| parent_id(parent) == id)?;
        let mut doc = Document::with_id(DocID::from_string(id).unwrap(), loose(&["body"]));
        doc.set("body", NormalValue::String(self.body_of(name)))
            .unwrap();
        doc.set_deleted(self.deleted.contains(&name));
        Some(doc)
    }

    fn vector_candidates(
        &self,
        k: usize,
        excluded: Option<&rapidhash::RapidHashSet<u64>>,
    ) -> Vec<u64> {
        self.searches.fetch_add(1, Ordering::Relaxed);
        self.widest.fetch_max(k, Ordering::Relaxed);
        (0..self.chunks.len() as u64)
            .filter(|id| self.chunks[*id as usize].indexed)
            .filter(|id| excluded.is_none_or(|excluded| !excluded.contains(id)))
            .take(k)
            .collect()
    }
}

impl Index {
    /// A parent's text: one paragraph per chunk it holds, so its cut gives them back.
    fn body_of(&self, parent: &str) -> String {
        self.chunks
            .iter()
            .filter(|chunk| chunk.parent == parent && chunk.listed)
            .map(|chunk| chunk.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// The text a chunk stores: the piece its parent's cut gives for it, or
    /// its own text when the parent's text no longer holds it.
    fn stored_text(&self, indexed: &IndexedChunk) -> String {
        if !indexed.listed {
            return indexed.text.clone();
        }
        let config = ChunkConfig::new(defra_core::DEFAULT_SPLITTER_VERSION, 64, 0).unwrap();
        split(&self.body_of(indexed.parent), &config)
            .into_iter()
            .map(|chunk| chunk.text)
            .find(|text| text.trim_end() == indexed.text)
            .expect("each paragraph is one chunk")
    }

    /// The `[_sourceID, hash, sourceCID]` entries of one parent's stored chunks.
    fn entries_of<'a>(&'a self, parent: &'a str) -> impl Iterator<Item = (u64, String)> + 'a {
        (0..self.chunks.len() as u64)
            .map(|id| self.chunk_doc(id))
            .enumerate()
            .filter(move |(_, chunk)| {
                chunk.get("_sourceID").and_then(NormalValue::as_str) == Some(parent)
            })
            .map(|(id, chunk)| {
                let hash = chunk.get("hash").and_then(NormalValue::as_str).unwrap();
                (id as u64, hash.to_string())
            })
    }
}

fn parent_id(name: &str) -> String {
    DocID::new_v0_from_seed(name).to_string()
}

fn loose(fields: &[&str]) -> schema::CollectionVersion {
    fields
        .iter()
        .enumerate()
        .fold(
            CollectionBuilder::new("Test", "bafytest"),
            |builder, (i, name)| {
                builder.field(FieldDescription::new(
                    i.to_string(),
                    *name,
                    FieldKind::Scalar(ScalarKind::None),
                    CType::LwwRegister,
                ))
            },
        )
        .build()
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for Index {
    async fn get_all(&self, collection: &str) -> Result<Vec<Document>> {
        assert_eq!(collection, CHUNKS);
        self.full_reads.fetch_add(1, Ordering::Relaxed);
        Ok((0..self.chunks.len() as u64)
            .map(|id| self.chunk_doc(id))
            .collect())
    }

    async fn stream_all_with_deleted(
        &self,
        _collection: &str,
        _show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        unreachable!("the search never reads a whole collection")
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection: &str,
        short_ids: &[u64],
        _show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        assert_eq!(collection, CHUNKS);
        if self.fails {
            return Ok(Box::new(FailsAfterOne {
                first: Some(self.chunk_doc(short_ids[0])),
                closed: Arc::clone(&self.closed),
            }));
        }
        let docs = short_ids
            .iter()
            .map(|id| (self.chunk_doc(*id), false))
            .collect();
        Ok(Box::new(VecStream::new(docs)))
    }

    async fn get_by_ids(&self, collection: &str, ids: &[String]) -> Result<FetchByIdsResult> {
        let docs = match collection {
            PARENTS => ids.iter().filter_map(|id| self.parent_doc(id)).collect(),
            _ => (0..self.chunks.len() as u64)
                .map(|id| self.chunk_doc(id))
                .filter(|chunk| ids.contains(&chunk.id().unwrap().to_string()))
                .collect(),
        };
        Ok(FetchByIdsResult::all_found(docs))
    }

    fn supports_index_queries(&self) -> bool {
        self.lookup != Lookup::FieldValue
    }

    async fn index_prefix_entries(
        &self,
        collection: &str,
        _index: &str,
        prefixes: &[Vec<NormalValue>],
        limit: Option<u64>,
    ) -> Result<Option<Vec<Vec<IndexEntryValues>>>> {
        assert_eq!(collection, CHUNKS);
        if self.lookup != Lookup::Entries {
            return Ok(None);
        }
        let mut remaining = limit.unwrap_or(u64::MAX);
        let entries = prefixes
            .iter()
            .map(|prefix| {
                let [parent] = prefix.as_slice() else {
                    unreachable!("a page asks for each parent's entries")
                };
                let entries: Vec<_> = self
                    .entries_of(parent.as_str().unwrap())
                    .take(usize::try_from(remaining).unwrap_or(usize::MAX))
                    .map(|(doc_short_id, entry)| IndexEntryValues {
                        doc_short_id,
                        values: vec![parent.clone(), NormalValue::String(entry)],
                    })
                    .collect();
                remaining = remaining.saturating_sub(entries.len() as u64);
                self.entry_limit.fetch_add(entries.len(), Ordering::Relaxed);
                entries
            })
            .collect();
        Ok(Some(entries))
    }

    async fn index_entries_outside(
        &self,
        collection: &str,
        _index: &str,
        known: &RapidHashSet<u64>,
        limit: usize,
    ) -> Result<Option<Vec<IndexEntryValues>>> {
        assert_eq!(collection, CHUNKS);
        if self.lookup != Lookup::Entries {
            return Ok(None);
        }
        let value = |doc: &Document, field: &str| doc.get(field).cloned().unwrap();
        let entries = (0..self.chunks.len() as u64)
            .filter(|id| !known.contains(id))
            .take(limit)
            .map(|id| {
                let chunk = self.chunk_doc(id);
                IndexEntryValues {
                    doc_short_id: id,
                    values: vec![value(&chunk, "_sourceID"), value(&chunk, "hash")],
                }
            })
            .collect();
        Ok(Some(entries))
    }

    async fn get_by_field_value(
        &self,
        _collection: &str,
        _field: &str,
        _value: &str,
    ) -> Result<Vec<Document>> {
        unreachable!("a page reads its chunks together")
    }

    fn supports_vector_search(&self) -> bool {
        true
    }

    fn supports_vector_search_excluding(&self) -> bool {
        self.scope
    }

    async fn vector_search(
        &self,
        collection: &str,
        _index_id: u32,
        _query: &[f64],
        k: usize,
        _effort: Option<usize>,
    ) -> Result<VectorCandidates> {
        assert_eq!(collection, CHUNKS);
        let short_ids = self.vector_candidates(k, None);
        Ok(VectorCandidates {
            index_reads: short_ids.len() as u64,
            short_ids,
        })
    }

    async fn vector_search_with_options(
        &self,
        collection: &str,
        _index_id: u32,
        _query: &[f64],
        k: usize,
        options: VectorSearchOptions<'_>,
    ) -> Result<VectorCandidates> {
        assert_eq!(collection, CHUNKS);
        self.scoped.fetch_add(1, Ordering::Relaxed);
        let short_ids = self.vector_candidates(k, options.excluded);
        Ok(VectorCandidates {
            index_reads: short_ids.len() as u64,
            short_ids,
        })
    }
}

/// A chunk stream that yields one chunk, then fails, and records its close.
struct FailsAfterOne {
    first: Option<Document>,
    closed: Arc<AtomicBool>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocStream for FailsAfterOne {
    async fn next(&mut self) -> Result<Option<(Document, bool)>> {
        match self.first.take() {
            Some(chunk) => Ok(Some((chunk, false))),
            None => Err(QueryError::execution("the chunk read failed")),
        }
    }

    async fn close(&mut self) -> Result<()> {
        self.closed.store(true, Ordering::Relaxed);
        Ok(())
    }
}

fn target(lookup: Lookup) -> ChunkTarget {
    let chunked = ChunkedField {
        field_name: "body".into(),
        max_chars: 64,
        overlap: 0,
        splitter_version: defra_core::DEFAULT_SPLITTER_VERSION,
        cutter: defra_core::DEFAULT_CUTTER.into(),
    };
    ChunkTarget {
        parent: PARENTS.into(),
        cutter: chunk_cutter(&chunked, &Cutters::default()).ok(),
        chunked,
        chunks: CHUNKS.into(),
        source_index: (lookup != Lookup::FieldValue).then(|| "source".to_string()),
        vector_indexes: Vec::new(),
        field: "v".into(),
        vector: vec![1.0, 0.0],
        metric: Metric::NegativeDot,
        app: None,
    }
}

struct AnyParent;

impl ParentCheck for AnyParent {
    fn accepts(&self, _parent: &Document) -> Result<bool> {
        Ok(true)
    }
}

/// Rejects one parent, the way a filter does.
struct AllBut(&'static str);

impl ParentCheck for AllBut {
    fn accepts(&self, parent: &Document) -> Result<bool> {
        Ok(parent.id().map(ToString::to_string) != Some(parent_id(self.0)))
    }
}

/// An app read validator on the chunk collection that refuses some chunks.
struct Refuses(Vec<String>);

#[async_trait]
impl ReadValidator for Refuses {
    fn governs(&self, _: &schema::CollectionVersion) -> bool {
        true
    }

    async fn may_read(&self, request: &ReadRequest<'_>) -> crate::Result<bool> {
        Ok(!self.0.iter().any(|id| id == request.doc_id))
    }
}

/// The chunk collection's own app check, refusing the chunks at `short_ids`.
fn refusing(short_ids: &[u64]) -> Option<AppReadCheck> {
    let refused = short_ids
        .iter()
        .map(|id| DocID::new_v0_from_seed(&format!("chunk {id}")).to_string())
        .collect();
    let validator: Arc<dyn ReadValidator> = Arc::new(Refuses(refused));
    AppReadCheck::bind(Some(&validator), None, &loose(&[]))
}

/// Runs a search for `k` parents: the ranked parents by name, sorted, and what it read.
fn run<C>(index: &Index, k: usize, check: &C) -> (Option<Vec<(&'static str, f64)>>, Reads)
where
    C: ParentCheck,
{
    run_on(index, &target(index.lookup), k, check)
}

fn run_on<C>(
    index: &Index,
    target: &ChunkTarget,
    k: usize,
    check: &C,
) -> (Option<Vec<(&'static str, f64)>>, Reads)
where
    C: ParentCheck,
{
    let search = ChunkSearch {
        fetcher: index,
        target,
        index_id: 0,
        k,
    };
    let found = workers::block_on(search.run(check)).unwrap().unwrap();
    let Searched::Ranked(parents) = found.searched else {
        return (None, found.reads);
    };
    let name = |id: String| {
        ["A", "B", "C", "D", "E"]
            .into_iter()
            .find(|name| parent_id(name) == id)
            .unwrap()
    };
    let mut ranked: Vec<(&'static str, f64)> = parents
        .into_iter()
        .map(|(parent, score)| (name(parent.id().unwrap().to_string()), score))
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(b.0));
    (Some(ranked), found.reads)
}

/// Why a search for `k` parents gave up, if it did, the short IDs of the stored
/// chunks it knows the index did not return, and the index lookups it took.
fn gave_up(index: &Index, k: usize) -> Option<(GaveUp, Option<Vec<u64>>, u64)> {
    let target = target(index.lookup);
    let search = ChunkSearch {
        fetcher: index,
        target: &target,
        index_id: 0,
        k,
    };
    let found = workers::block_on(search.run(&AnyParent)).unwrap().unwrap();
    match found.searched {
        Searched::Exhausted { gave_up, rest, .. } => {
            let rest = rest.map(|rest| {
                let chunks = rest.chunks.into_values().flatten();
                let mut ids: Vec<u64> = chunks.map(|(_, id)| id).collect();
                ids.sort_unstable();
                ids
            });
            Some((gave_up, rest, found.reads.index_lookups))
        }
        Searched::Ranked(_) => None,
    }
}

/// The parents a search for `k` ranks, by name, sorted.
fn search<C>(index: &Index, k: usize, check: &C) -> Option<Vec<(&'static str, f64)>>
where
    C: ParentCheck,
{
    run(index, k, check).0
}

#[test]
fn the_search_widens_until_its_chunks_name_k_parents() {
    let index = Index::new(vec![
        chunk("A", 0.9),
        chunk("A", 0.8),
        chunk("A", 0.7),
        chunk("B", 0.6),
        chunk("C", 0.5),
    ]);
    let ranked = search(&index, 2, &AnyParent).unwrap();
    assert_eq!(ranked, vec![("A", 0.9), ("B", 0.6)]);
    // The first two chunks are both A's; the first four reach B.
    assert_eq!(index.searches.load(Ordering::Relaxed), 2);
    assert_eq!(index.widest.load(Ordering::Relaxed), 4);
}

#[test]
fn a_superseded_chunk_never_ranks_its_parent() {
    let index = Index::new(vec![superseded("A", 0.9), chunk("B", 0.6), chunk("A", 0.1)]);
    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("A", 0.1), ("B", 0.6)]
    );
}

#[test]
fn a_forged_chunk_never_ranks_its_parent() {
    let index = Index::new(vec![forged("A", 0.9), chunk("B", 0.6), chunk("A", 0.1)]);
    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("A", 0.1), ("B", 0.6)]
    );
}

#[test]
fn a_parent_scores_the_best_chunk_the_index_returned_not_one_it_missed() {
    for lookup in LOOKUPS {
        let mut index = Index::new(vec![chunk("B", 0.6), chunk("A", 0.5), missed("A", 0.95)]);
        index.lookup = lookup;
        let (ranked, reads) = run(&index, 2, &AnyParent);
        assert_eq!(ranked.unwrap(), vec![("A", 0.5), ("B", 0.6)]);
        // The two returned chunks and their two parents; A's missed chunk is never read.
        assert_eq!((reads.docs, reads.index_lookups), (4, 0));
        assert_eq!(index.full_reads.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn a_routed_parent_reads_only_the_chunks_the_index_returned() {
    let mut chunks = vec![chunk("A", 0.9)];
    chunks.extend((0..100).map(|i| chunk("A", 0.5 - f64::from(i) * 0.001)));
    chunks.push(chunk("B", 0.3));
    for lookup in LOOKUPS {
        let mut index = Index::new(chunks.clone());
        index.lookup = lookup;
        let (ranked, reads) = run(&index, 1, &AnyParent);
        assert_eq!(ranked.unwrap(), vec![("A", 0.9)]);
        // One chunk and its parent, though the parent lists 101.
        assert_eq!((reads.docs, reads.index_lookups), (2, 0));
        assert_eq!(index.searches.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn a_deleted_parent_never_ranks() {
    let mut index = Index::new(vec![chunk("A", 0.9), chunk("B", 0.6)]);
    index.deleted = vec!["A"];
    assert_eq!(search(&index, 1, &AnyParent).unwrap(), vec![("B", 0.6)]);
}

#[test]
fn a_rejected_parent_is_skipped_and_the_search_widens_past_it() {
    let index = Index::new(vec![chunk("A", 0.9), chunk("A", 0.8), chunk("B", 0.2)]);
    assert_eq!(search(&index, 1, &AllBut("A")).unwrap(), vec![("B", 0.2)]);
}

/// An index whose chunk collection lists its entries.
fn listing(chunks: Vec<IndexedChunk>) -> Index {
    Index {
        lookup: Lookup::Entries,
        ..Index::new(chunks)
    }
}

#[test]
fn an_index_that_runs_out_before_k_parents_reports_it() {
    let index = listing(vec![chunk("A", 0.9), chunk("B", 0.8)]);
    assert_eq!(gave_up(&index, 3), Some((GaveUp::RanOut, Some(vec![]), 1)));
    assert_eq!(index.searches.load(Ordering::Relaxed), 1);
}

#[test]
fn a_wider_search_that_finds_nothing_new_lists_what_it_was_not_given() {
    let index = listing(vec![
        chunk("A", 0.9),
        chunk("A", 0.8),
        chunk("B", 0.7),
        missed("C", 0.6),
    ]);
    assert_eq!(
        gave_up(&index, 3),
        Some((GaveUp::NothingNew, Some(vec![3]), 1))
    );
    // Three chunks for three, then the same three for six.
    assert_eq!(index.widest.load(Ordering::Relaxed), 6);
}

#[test]
fn an_index_that_runs_out_lists_the_stored_chunks_it_was_not_given() {
    let index = listing(vec![chunk("A", 0.9), chunk("B", 0.8), missed("C", 0.7)]);
    assert_eq!(gave_up(&index, 3), Some((GaveUp::RanOut, Some(vec![2]), 1)));
}

#[test]
fn a_collection_whose_entries_cannot_be_read_lists_nothing() {
    for lookup in [Lookup::FieldValue, Lookup::NoEntries] {
        let mut index = Index::new(vec![chunk("A", 0.9), chunk("B", 0.8)]);
        index.lookup = lookup;
        assert_eq!(gave_up(&index, 3), Some((GaveUp::RanOut, None, 0)));
    }
}

#[test]
fn a_parent_the_search_could_not_use_has_no_known_rest() {
    let mut index = listing(vec![chunk("A", 0.9), chunk("B", 0.8), missed("B", 0.7)]);
    index.deleted = vec!["B"];
    let target = target(index.lookup);
    let search = ChunkSearch {
        fetcher: &index,
        target: &target,
        index_id: 0,
        k: 3,
    };
    let found = workers::block_on(search.run(&AnyParent)).unwrap().unwrap();
    let Searched::Exhausted {
        rest: Some(rest), ..
    } = found.searched
    else {
        panic!("one parent can't fill a page of three");
    };
    assert_eq!(rest.of(&parent_id("A")), Some(&[][..]));
    assert_eq!(rest.of(&parent_id("B")), None);
}

#[test]
fn a_rest_that_does_not_fit_its_bound_is_not_used() {
    let stored = |outside: usize| {
        let mut chunks = vec![chunk("A", 0.9)];
        chunks.extend((0..outside).map(|_| IndexedChunk {
            indexed: false,
            ..superseded("B", 0.5)
        }));
        listing(chunks)
    };
    let (_, rest, _) = gave_up(&stored(REST_CHUNKS), 2).unwrap();
    assert_eq!(rest.map(|rest| rest.len()), Some(REST_CHUNKS));
    let (_, rest, lookups) = gave_up(&stored(REST_CHUNKS + 1), 2).unwrap();
    assert_eq!((rest, lookups), (None, 1));
}

#[test]
fn the_search_stops_at_the_candidate_budget() {
    let chunks = (0..=MAX_VECTOR_CANDIDATES)
        .map(|_| superseded("A", 0.5))
        .collect();
    let index = listing(chunks);
    assert_eq!(gave_up(&index, 1), Some((GaveUp::Budget, None, 0)));
    assert_eq!(index.widest.load(Ordering::Relaxed), MAX_VECTOR_CANDIDATES);
}

#[test]
fn the_budget_grows_with_the_parents_the_page_needs() {
    let mut chunks: Vec<IndexedChunk> = (0..MAX_VECTOR_CANDIDATES + 100)
        .map(|_| superseded("A", 0.5))
        .collect();
    chunks.extend([chunk("B", 0.4), chunk("C", 0.3)]);
    let index = Index::new(chunks);
    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("B", 0.4), ("C", 0.3)]
    );
    assert_eq!(
        index.widest.load(Ordering::Relaxed),
        2 * MAX_VECTOR_CANDIDATES
    );
}

#[test]
fn a_scoped_search_excludes_an_accepted_parent_from_later_candidates() {
    let mut index = Index::new(vec![
        chunk("A", 0.9),
        chunk("A", 0.8),
        chunk("B", 0.7),
        chunk("C", 0.6),
    ]);
    index.lookup = Lookup::Entries;
    index.scope = true;

    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("A", 0.9), ("B", 0.7)]
    );
    assert_eq!(index.searches.load(Ordering::Relaxed), 2);
    assert_eq!(index.widest.load(Ordering::Relaxed), 2);
}

#[test]
fn a_scoped_exclusion_reads_no_more_than_the_remaining_budget() {
    let mut chunks = vec![chunk("A", 0.9)];
    chunks.extend(
        (0..2 * MAX_VECTOR_CANDIDATES + 10).map(|i| superseded("A", 0.8 - i as f64 * 0.001)),
    );
    let mut index = Index::new(chunks);
    index.lookup = Lookup::Entries;
    index.scope = true;

    assert!(gave_up(&index, 2).is_some());
    assert_eq!(
        index.entry_limit.load(Ordering::Relaxed),
        2 * MAX_VECTOR_CANDIDATES - 2
    );
}

#[test]
fn an_exclusion_lookup_cut_short_ends_scoping() {
    let mut chunks = vec![chunk("A", 0.9)];
    chunks.extend(
        (0..2 * MAX_VECTOR_CANDIDATES + 10).map(|i| superseded("A", 0.8 - i as f64 * 0.001)),
    );
    let mut index = Index::new(chunks);
    index.lookup = Lookup::Entries;
    index.scope = true;

    assert_eq!(
        gave_up(&index, 2).map(|(gave_up, rest, _)| (gave_up, rest)),
        Some((GaveUp::Budget, None))
    );
    assert_eq!(index.scoped.load(Ordering::Relaxed), 0);
}

#[test]
fn an_exclusion_lookup_within_its_limit_keeps_scoping() {
    let mut chunks = vec![chunk("A", 0.9)];
    chunks.extend((0..10).map(|i| superseded("A", 0.8 - f64::from(i) * 0.001)));
    chunks.push(chunk("B", 0.5));
    chunks.push(chunk("C", 0.4));
    let mut index = Index::new(chunks);
    index.lookup = Lookup::Entries;
    index.scope = true;

    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("A", 0.9), ("B", 0.5)]
    );
    assert_eq!(index.scoped.load(Ordering::Relaxed), 1);
    assert_eq!(index.searches.load(Ordering::Relaxed), 2);
}

#[test]
fn a_scope_without_short_ids_falls_back_to_unscoped_widening() {
    let mut index = Index::new(vec![
        chunk("A", 0.9),
        chunk("A", 0.8),
        chunk("B", 0.7),
        chunk("C", 0.6),
    ]);
    index.lookup = Lookup::NoEntries;
    index.scope = true;

    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("A", 0.9), ("B", 0.7)]
    );
    assert_eq!(index.searches.load(Ordering::Relaxed), 2);
}

#[test]
fn a_scoped_batch_without_a_new_parent_keeps_widening() {
    let mut index = Index::new(vec![
        chunk("A", 0.9),
        superseded("B", 0.8),
        superseded("C", 0.7),
        chunk("D", 0.6),
    ]);
    index.lookup = Lookup::Entries;
    index.scope = true;

    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("A", 0.9), ("D", 0.6)]
    );
    assert_eq!(index.searches.load(Ordering::Relaxed), 3);
}

#[test]
fn a_parent_below_the_top_k_is_dropped() {
    let index = Index::new(vec![
        chunk("A", 0.9),
        chunk("A", 0.8),
        chunk("B", 0.7),
        chunk("C", 0.6),
        missed("C", 0.95),
    ]);
    let (ranked, reads) = run(&index, 2, &AnyParent);
    assert_eq!(ranked.unwrap(), vec![("A", 0.9), ("B", 0.7)]);
    // Four chunks and three parents, nothing read again.
    assert_eq!((reads.docs, reads.index_lookups), (7, 0));
}

#[test]
fn a_parent_tied_with_the_kth_stays_on_the_page() {
    let index = Index::new(vec![
        chunk("A", 0.9),
        chunk("A", 0.8),
        chunk("B", 0.7),
        chunk("C", 0.7),
    ]);
    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("A", 0.9), ("B", 0.7), ("C", 0.7)]
    );
}

#[test]
fn a_scoped_search_reaches_a_parent_tied_with_the_kth() {
    let mut index = Index::new(vec![
        chunk("A", 0.9),
        chunk("A", 0.8),
        chunk("B", 0.7),
        chunk("C", 0.7),
        missed("C", 0.95),
    ]);
    index.lookup = Lookup::Entries;
    index.scope = true;
    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("A", 0.9), ("B", 0.7), ("C", 0.7)]
    );
}

#[test]
fn a_cut_short_exclusion_lookup_still_settles_ties_of_the_page() {
    let mut chunks = vec![
        chunk("A", 0.99),
        superseded("A", 0.98),
        chunk("B", 0.8),
        superseded("A", 0.7),
        chunk("C", 0.8),
        chunk("D", 0.6),
    ];
    // A's stored list is over the remaining budget although only three of its
    // chunks are indexed, so the lookup is cut short before C is reached.
    chunks.extend((0..8200).map(|i| IndexedChunk {
        indexed: false,
        ..superseded("A", 0.5 - i as f64 * 0.00001)
    }));
    let mut index = Index::new(chunks);
    index.lookup = Lookup::Entries;
    index.scope = true;

    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("A", 0.99), ("B", 0.8), ("C", 0.8)]
    );
}

#[test]
fn a_cut_short_exclusion_lookup_does_not_force_nothing_new_fallback() {
    let mut chunks = vec![
        chunk("A", 0.9),
        superseded("A", 0.8),
        chunk("B", 0.8),
        superseded("B", 0.8),
    ];
    // A's list fits, B's does not: the lookup that would list B's chunks is
    // cut short once both parents qualify.
    chunks.extend((0..8200).map(|i| IndexedChunk {
        indexed: false,
        ..superseded("B", 0.7 - i as f64 * 0.00001)
    }));
    let mut index = Index::new(chunks);
    index.lookup = Lookup::Entries;
    index.scope = true;

    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("A", 0.9), ("B", 0.8)]
    );
}

#[test]
fn budget_zero_from_exclusion_lookup_keeps_exclusions() {
    let mut chunks = vec![chunk("A", 0.9)];
    chunks.extend((0..7999).map(|i| superseded("A", 0.89 - i as f64 * 0.000001)));
    chunks.extend((0..300).map(|i| superseded("C", 0.5 - i as f64 * 0.000001)));
    chunks.push(chunk("B", 0.7));
    let mut index = Index::new(chunks);
    index.lookup = Lookup::Entries;
    index.scope = true;

    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("A", 0.9), ("B", 0.7)]
    );
}

#[test]
fn exclusion_lookups_stay_inside_the_remaining_budget_in_total() {
    let mut chunks = vec![
        chunk("A", 0.99),
        superseded("A", 0.98),
        chunk("B", 0.9),
        chunk("B", 0.9),
    ];
    chunks.extend((0..5000).map(|i| IndexedChunk {
        indexed: false,
        ..superseded("A", 0.5 - i as f64 * 0.00001)
    }));
    chunks.extend((0..5000).map(|i| IndexedChunk {
        indexed: false,
        ..superseded("B", 0.4 - i as f64 * 0.00001)
    }));
    let mut index = Index::new(chunks);
    index.lookup = Lookup::Entries;
    index.scope = true;

    let _ = search(&index, 2, &AnyParent);
    let entries = index.entry_limit.load(Ordering::Relaxed);
    assert!(
        entries > 0 && entries <= 2 * MAX_VECTOR_CANDIDATES,
        "exclusion lookups read {entries} entries, over the {} full budget",
        2 * MAX_VECTOR_CANDIDATES
    );
}

#[test]
fn a_scoped_search_reaches_every_parent_tied_with_the_kth() {
    let mut index = Index::new(vec![
        chunk("A", 0.9),
        chunk("A", 0.8),
        chunk("B", 0.7),
        chunk("C", 0.7),
        chunk("D", 0.7),
        missed("D", 0.95),
        chunk("E", 0.6),
    ]);
    index.lookup = Lookup::Entries;
    index.scope = true;
    assert_eq!(
        search(&index, 2, &AnyParent).unwrap(),
        vec![("A", 0.9), ("B", 0.7), ("C", 0.7), ("D", 0.7)]
    );
    // Once the page is full the next scoped batch asks for twice as many, so
    // the ties are settled in one wider search rather than one per parent.
    assert_eq!(index.searches.load(Ordering::Relaxed), 3);
    assert_eq!(index.widest.load(Ordering::Relaxed), 4);
}

#[test]
fn a_search_that_runs_out_keeps_what_it_scored_for_the_fallback() {
    let mut index = Index::new(vec![chunk("A", 0.9), chunk("B", 0.8)]);
    index.lookup = Lookup::Entries;
    let target = target(index.lookup);
    let search = ChunkSearch {
        fetcher: &index,
        target: &target,
        index_id: 0,
        k: 3,
    };
    let found = workers::block_on(search.run(&AnyParent)).unwrap().unwrap();
    let Searched::Exhausted {
        gave_up,
        rest,
        known,
    } = found.searched
    else {
        panic!("two parents can't fill a page of three");
    };
    assert_eq!(gave_up, GaveUp::RanOut);
    assert!(
        rest.unwrap().chunks.is_empty(),
        "the index returned every chunk"
    );
    let ids = [parent_id("A"), parent_id("B")];
    let returned: Vec<Option<f64>> = ids.iter().map(|id| known[id].returned_best()).collect();
    assert_eq!(returned, vec![Some(0.9), Some(0.8)]);
    let wanted: Vec<Wanted<'_>> = ids
        .iter()
        .map(|id| Wanted {
            parent_id: id,
            listed: &known[id].listed,
            held: &known[id].held,
            rest: None,
        })
        .collect();
    let mut reads = Reads::default();
    let scores = workers::block_on(best_scores(&index, &target, &wanted, &mut reads))
        .unwrap()
        .unwrap();
    assert_eq!(scores, vec![Some(0.9), Some(0.8)]);
    // Every copy is held, so the page reads index entries and no chunk.
    assert_eq!((reads.docs, reads.index_lookups), (0, 1));
}

#[test]
fn a_page_whose_rest_is_known_reads_those_chunks_and_no_index() {
    let found = chunk("A", 0.5);
    let index = listing(vec![
        chunk("B", 0.6),
        found.clone(),
        IndexedChunk {
            indexed: false,
            ..copy_of(&found, 0.95)
        },
        missed("C", 0.4),
        IndexedChunk {
            indexed: false,
            ..superseded("C", 0.99)
        },
    ]);
    let target = target(index.lookup);
    let search = ChunkSearch {
        fetcher: &index,
        target: &target,
        index_id: 0,
        k: 4,
    };
    let searched = workers::block_on(search.run(&AnyParent)).unwrap().unwrap();
    let Searched::Exhausted {
        rest: Some(rest),
        known,
        ..
    } = searched.searched
    else {
        panic!("the index names two parents and its entries list the rest");
    };
    let (a, c) = (parent_id("A"), parent_id("C"));
    let listed = target.listed(&index.parent_doc(&c).unwrap()).unwrap();
    let wanted = [
        Wanted {
            parent_id: &a,
            listed: &known[&a].listed,
            held: &known[&a].held,
            rest: rest.of(&a),
        },
        Wanted {
            parent_id: &c,
            listed: &listed,
            held: &RapidHashMap::new(),
            rest: rest.of(&c),
        },
    ];
    let mut reads = Reads::default();
    let scores = workers::block_on(best_scores(&index, &target, &wanted, &mut reads))
        .unwrap()
        .unwrap();
    assert_eq!(scores, vec![Some(0.95), Some(0.4)]);
    // The other copy and C's listed chunk: not the copy held, nor the replaced chunk.
    assert_eq!((reads.docs, reads.index_lookups), (2, 0));
}

#[test]
fn a_page_looks_up_only_the_parents_whose_rest_is_unknown() {
    let index = listing(vec![missed("A", 0.9), missed("B", 0.8)]);
    let target = target(index.lookup);
    let (a, b) = (parent_id("A"), parent_id("B"));
    let listed = |id: &str| target.listed(&index.parent_doc(id).unwrap()).unwrap();
    let (listed_a, listed_b) = (listed(&a), listed(&b));
    let held = RapidHashMap::new();
    let rest: Vec<(String, u64)> = listed_a.iter().map(|hash| (hash.clone(), 0)).collect();
    let wanted = [
        Wanted {
            parent_id: &a,
            listed: &listed_a,
            held: &held,
            rest: Some(&rest),
        },
        Wanted {
            parent_id: &b,
            listed: &listed_b,
            held: &held,
            rest: None,
        },
    ];
    let mut reads = Reads::default();
    let scores = workers::block_on(best_scores(&index, &target, &wanted, &mut reads))
        .unwrap()
        .unwrap();
    assert_eq!(scores, vec![Some(0.9), Some(0.8)]);
    assert_eq!((reads.docs, reads.index_lookups), (2, 1));
}

const LOOKUPS: [Lookup; 3] = [Lookup::FieldValue, Lookup::Entries, Lookup::NoEntries];

#[test]
fn two_copies_of_one_hash_read_together_rank_by_the_better() {
    let best = chunk("A", 0.9);
    for lookup in LOOKUPS {
        let mut index = Index::new(vec![best.clone(), copy_of(&best, 0.4), chunk("B", 0.3)]);
        index.lookup = lookup;
        assert_eq!(
            search(&index, 2, &AnyParent).unwrap(),
            vec![("A", 0.9), ("B", 0.3)]
        );
    }
}

#[test]
fn the_exact_score_reads_a_held_hash_again_when_the_index_missed_a_better_copy() {
    let found = chunk("A", 0.5);
    for lookup in LOOKUPS {
        let mut index = Index::new(vec![
            chunk("B", 0.6),
            found.clone(),
            IndexedChunk {
                indexed: false,
                ..copy_of(&found, 0.95)
            },
        ]);
        index.lookup = lookup;
        let target = target(lookup);
        let search = ChunkSearch {
            fetcher: &index,
            target: &target,
            index_id: 0,
            k: 3,
        };
        let searched = workers::block_on(search.run(&AnyParent)).unwrap().unwrap();
        let Searched::Exhausted { known, .. } = searched.searched else {
            panic!("two parents can't fill a page of three");
        };
        let id = parent_id("A");
        assert_eq!(known[&id].returned_best(), Some(0.5));
        let wanted = [Wanted {
            parent_id: &id,
            listed: &known[&id].listed,
            held: &known[&id].held,
            rest: None,
        }];
        let scores =
            workers::block_on(best_scores(&index, &target, &wanted, &mut Reads::default()))
                .unwrap()
                .unwrap();
        assert_eq!(scores, vec![Some(0.95)]);
    }
}

#[test]
fn a_chunk_its_own_app_check_refuses_never_scores_its_parent() {
    let index = Index::new(vec![chunk("A", 0.9), chunk("B", 0.6), chunk("A", 0.1)]);
    let target = target(index.lookup).with_app(refusing(&[0]));
    let ranked = run_on(&index, &target, 2, &AnyParent).0.unwrap();
    assert_eq!(ranked, vec![("A", 0.1), ("B", 0.6)]);
}

#[test]
fn the_exact_score_skips_a_chunk_its_own_app_check_refuses() {
    let index = Index::new(vec![chunk("A", 0.9), chunk("A", 0.1)]);
    let target = target(index.lookup).with_app(refusing(&[0]));
    let parent = index.parent_doc(&parent_id("A")).unwrap();
    let (id, listed) = (parent_id("A"), target.listed(&parent).unwrap());
    let held = RapidHashMap::new();
    let wanted = [Wanted {
        parent_id: &id,
        listed: &listed,
        held: &held,
        rest: None,
    }];
    let scores = workers::block_on(best_scores(&index, &target, &wanted, &mut Reads::default()))
        .unwrap()
        .unwrap();
    assert_eq!(scores, vec![Some(0.1)]);
}

#[test]
fn a_chunk_read_that_fails_still_closes_its_stream() {
    let mut index = Index::new(vec![chunk("A", 0.9), chunk("B", 0.6)]);
    index.fails = true;
    let target = target(index.lookup);
    let search = ChunkSearch {
        fetcher: &index,
        target: &target,
        index_id: 0,
        k: 2,
    };
    let failed = workers::block_on(search.run(&AnyParent)).unwrap();
    assert!(failed.is_err());
    assert!(index.closed.load(Ordering::Relaxed));
}
