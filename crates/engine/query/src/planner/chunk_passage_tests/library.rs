//! A library of articles and their chunks behind an exact vector index.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use chunk_split::hash::text_hash;
use chunk_split::split::{split, ChunkConfig};
use document::{DocID, Document, NormalValue};
use rapidhash::RapidHashSet;
use regolith::sync::OnceCell;

use crate::doc_stream::DocStream;
use crate::error::{QueryError, Result};
use crate::fetcher::{DocFetcher, FetchByIdsResult, VectorCandidates};
use crate::test_utils::test_collection;

pub(super) const PARENTS: &str = "Article";
pub(super) const CHUNKS: &str = "Article__body_chunk";

/// One stored chunk of article `parent`. Its place in the library is its short ID.
#[derive(Clone)]
pub(super) struct Stored {
    pub parent: usize,
    /// Which of its article's paragraphs it holds. Two chunks of one paragraph are copies.
    pub paragraph: usize,
    /// Whether its article's text still holds that paragraph.
    pub listed: bool,
    /// Whether its hash matches its text.
    pub honest: bool,
    pub vector: Option<[f64; 2]>,
}

pub(super) fn chunk(parent: usize, paragraph: usize, vector: [f64; 2]) -> Stored {
    Stored {
        parent,
        paragraph,
        listed: true,
        honest: true,
        vector: Some(vector),
    }
}

#[derive(Default)]
pub(super) struct Library {
    pub chunks: Vec<Stored>,
    pub deleted_parents: RapidHashSet<usize>,
    /// Chunks an approximate index never returns.
    pub missed: RapidHashSet<u64>,
    /// Chunks an approximate index returns only when asked for at least this many.
    pub late: (RapidHashSet<u64>, usize),
    /// Whether the node can search vectors. Without it every query is exhaustive.
    pub searchable: bool,
    /// Whether a read of the index's chunks fails after its first chunk.
    pub search_read_fails: bool,
    /// Whether a read of every chunk fails after its first chunk.
    pub full_read_fails: bool,
    pub searches: AtomicUsize,
    pub widest: AtomicUsize,
    pub chunk_reads: AtomicUsize,
    pub open_streams: std::sync::Arc<AtomicUsize>,
    pub every_chunk_read: AtomicBool,
    docs: OnceCell<Vec<Document>>,
}

impl Library {
    pub(super) fn new(chunks: Vec<Stored>) -> Self {
        Self {
            chunks,
            searchable: true,
            ..Default::default()
        }
    }

    pub(super) fn chunk_id(short_id: usize) -> String {
        DocID::new_v0_from_seed(&format!("chunk {short_id}")).to_string()
    }

    pub(super) fn parent_id(parent: usize) -> String {
        DocID::new_v0_from_seed(&format!("article {parent}")).to_string()
    }

    /// An article's text: one paragraph per one its chunks list, so its cut gives them back.
    fn body(&self, parent: usize) -> String {
        let mut paragraphs: Vec<usize> = self
            .chunks
            .iter()
            .filter(|chunk| chunk.parent == parent && chunk.listed)
            .map(|chunk| chunk.paragraph)
            .collect();
        paragraphs.sort_unstable();
        paragraphs.dedup();
        paragraphs
            .into_iter()
            .map(|paragraph| paragraph_text(parent, paragraph))
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// The text a chunk stores: the piece its article's cut gives for its
    /// paragraph, or the paragraph alone when the text no longer holds it.
    fn text(&self, chunk: &Stored) -> String {
        let paragraph = paragraph_text(chunk.parent, chunk.paragraph);
        if !chunk.listed {
            return format!("{paragraph} It was cut.");
        }
        let config = ChunkConfig::new(defra_core::DEFAULT_SPLITTER_VERSION, 64, 0).unwrap();
        split(&self.body(chunk.parent), &config)
            .into_iter()
            .map(|piece| piece.text)
            .find(|text| text.trim_end() == paragraph)
            .expect("each paragraph is one chunk")
    }

    /// Every chunk document, cut once.
    fn docs(&self) -> &[Document] {
        self.docs.get_or_init_racy(|| {
            (0..self.chunks.len())
                .map(|id| self.chunk_doc(id))
                .collect()
        })
    }

    fn chunk_doc(&self, short_id: usize) -> Document {
        let stored = &self.chunks[short_id];
        let text = self.text(stored);
        let hash = match stored.honest {
            true => text_hash(&text),
            false => text_hash("another text"),
        };
        let mut doc = Document::with_id(
            DocID::from_string(&Self::chunk_id(short_id)).unwrap(),
            test_collection(&["_sourceID", "text", "hash", "body_v"]),
        );
        let vector = stored.vector.map_or(NormalValue::Null, |vector| {
            NormalValue::Float64Array(vector.to_vec())
        });
        for (field, value) in [
            (
                "_sourceID",
                NormalValue::String(Self::parent_id(stored.parent)),
            ),
            ("text", NormalValue::String(text)),
            ("hash", NormalValue::String(hash)),
            ("body_v", vector),
        ] {
            doc.set(field, value).unwrap();
        }
        doc
    }

    fn parent_doc(&self, id: &str) -> Option<Document> {
        let parent = self
            .chunks
            .iter()
            .map(|chunk| chunk.parent)
            .find(|parent| Self::parent_id(*parent) == id)?;
        let mut doc =
            Document::with_id(DocID::from_string(id).unwrap(), test_collection(&["body"]));
        doc.set("body", NormalValue::String(self.body(parent)))
            .unwrap();
        doc.set_deleted(self.deleted_parents.contains(&parent));
        Some(doc)
    }

    fn stream<I>(&self, short_ids: I, fails: bool) -> Box<dyn DocStream>
    where
        I: IntoIterator<Item = usize>,
    {
        self.open_streams.fetch_add(1, Ordering::Relaxed);
        Box::new(CountedStream {
            docs: short_ids
                .into_iter()
                .map(|id| self.docs()[id].clone())
                .collect::<Vec<_>>()
                .into_iter(),
            left: fails.then_some(1),
            open: self.open_streams.clone(),
        })
    }
}

fn paragraph_text(parent: usize, paragraph: usize) -> String {
    // Long enough that the splitter never packs two into one chunk.
    format!("Article {parent} has paragraph {paragraph} of its own here.")
}

/// A chunk stream that records its close, and fails once `left` chunks were read.
struct CountedStream {
    docs: std::vec::IntoIter<Document>,
    left: Option<usize>,
    open: std::sync::Arc<AtomicUsize>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocStream for CountedStream {
    async fn next(&mut self) -> Result<Option<(Document, bool)>> {
        match &mut self.left {
            Some(0) => return Err(QueryError::execution("the chunk read failed")),
            Some(left) => *left -= 1,
            None => {}
        }
        Ok(self.docs.next().map(|doc| (doc, false)))
    }

    async fn close(&mut self) -> Result<()> {
        self.open.fetch_sub(1, Ordering::Relaxed);
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for Library {
    async fn get_all(&self, _: &str) -> Result<Vec<Document>> {
        unreachable!("a passage search streams its chunks")
    }

    async fn stream_all_with_deleted(
        &self,
        collection: &str,
        _: bool,
    ) -> Result<Box<dyn DocStream>> {
        assert_eq!(collection, CHUNKS);
        self.every_chunk_read.store(true, Ordering::Relaxed);
        Ok(self.stream(0..self.chunks.len(), self.full_read_fails))
    }

    async fn stream_by_doc_ids(
        &self,
        _collection_name: &str,
        _doc_ids: &[String],
    ) -> Result<Option<Box<dyn DocStream>>> {
        Ok(None)
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection: &str,
        short_ids: &[u64],
        _: bool,
    ) -> Result<Box<dyn DocStream>> {
        assert_eq!(collection, CHUNKS);
        self.chunk_reads
            .fetch_add(short_ids.len(), Ordering::Relaxed);
        let ids = short_ids.iter().map(|id| *id as usize);
        Ok(self.stream(ids, self.search_read_fails))
    }

    async fn get_by_ids(&self, collection: &str, ids: &[String]) -> Result<FetchByIdsResult> {
        let docs = match collection {
            PARENTS => ids.iter().filter_map(|id| self.parent_doc(id)).collect(),
            _ => (0..self.chunks.len())
                .filter(|id| ids.contains(&Self::chunk_id(*id)))
                .map(|id| self.docs()[id].clone())
                .collect(),
        };
        Ok(FetchByIdsResult::all_found(docs))
    }

    async fn get_by_field_value(
        &self,
        collection: &str,
        _: &str,
        parent: &str,
    ) -> Result<Vec<Document>> {
        assert_eq!(collection, CHUNKS);
        Ok((0..self.chunks.len())
            .filter(|id| Self::parent_id(self.chunks[*id].parent) == parent)
            .map(|id| self.docs()[id].clone())
            .collect())
    }

    fn supports_vector_search(&self) -> bool {
        self.searchable
    }

    async fn vector_search(
        &self,
        collection: &str,
        _: u32,
        query: &[f64],
        k: usize,
        _: Option<usize>,
    ) -> Result<VectorCandidates> {
        assert_eq!(collection, CHUNKS);
        self.searches.fetch_add(1, Ordering::Relaxed);
        self.widest.fetch_max(k, Ordering::Relaxed);
        let mut hits: Vec<(f64, u64)> = (0..)
            .zip(&self.chunks)
            .filter(|(id, _)| !self.missed.contains(id))
            .filter(|(id, _)| k >= self.late.1 || !self.late.0.contains(id))
            .filter_map(|(id, chunk)| {
                let vector = chunk.vector?;
                Some((vector[0] * query[0] + vector[1] * query[1], id))
            })
            .collect();
        // The flat engine's order: nearest first, equal ones by short ID.
        hits.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let short_ids: Vec<u64> = hits.into_iter().take(k).map(|(_, id)| id).collect();
        Ok(VectorCandidates {
            index_reads: short_ids.len() as u64,
            short_ids,
        })
    }
}
