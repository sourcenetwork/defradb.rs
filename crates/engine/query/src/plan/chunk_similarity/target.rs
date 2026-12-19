//! What a parent's `SIMILARITY` on a chunked embedding reads and scores.

use chunk_split::split::{Cut, Cutters};
use defra_core::vector::Metric;
use document::Document;
use rapidhash::RapidHashSet;
use schema::{ChunkedField, CollectionVersion, CHUNK_HASH_FIELD, CHUNK_SOURCE_ID_FIELD};

use crate::access_hooks::read::app_allows;
use crate::access_hooks::AppReadCheck;
use crate::error::{QueryError, Result};
use crate::json_convert::normal_value_to_json;
use crate::mapper::Similarity;
use crate::plan::chunk_parent::{chunk_cutter, cut_hashes};
use crate::plan::similarity::{score_vectors, SimilarityNode};

/// A `SIMILARITY` on a parent whose target embedding lives on its chunks.
#[derive(Debug, Clone)]
pub(crate) struct ChunkTarget {
    pub parent: String,
    /// The parent's `@chunk` field the chunks are cut from.
    pub chunked: ChunkedField,
    pub chunks: String,
    /// The index led by `_sourceID` and `hash`, when the chunk collection has one.
    pub source_index: Option<String>,
    /// The vector indexes on `field`, by ID and name.
    pub vector_indexes: Vec<(u32, String)>,
    pub field: String,
    pub vector: Vec<f64>,
    /// The metric the chunk field's index ranks by.
    pub metric: Metric,
    /// Whether the chunk vector index search reads pending maintenance
    /// writes: the query's choice, which a routed scan replaces with its
    /// route's, so an index that keeps none searches as the default does.
    pub include_pending: bool,
    /// The chunk collection's own app read check, as a chunk query runs it.
    pub app: Option<AppReadCheck>,
    /// `None` when this node can't run the field's cutter, so nothing scores.
    pub cutter: Option<Cut>,
}

impl ChunkTarget {
    /// The target for `similarity` on `parent`, when `chunks` holds its embedding.
    pub(crate) fn new(
        parent: &CollectionVersion,
        chunks: &CollectionVersion,
        similarity: &Similarity,
        cutters: &Cutters,
    ) -> Option<Self> {
        let chunked = parent.chunked_field(&chunks.chunk_of.as_ref()?.field_name)?;
        let source_index = chunks
            .indexes
            .iter()
            .find(|index| {
                let names: Vec<&str> = index.fields.iter().map(|f| f.name.as_str()).collect();
                names.starts_with(&[CHUNK_SOURCE_ID_FIELD, CHUNK_HASH_FIELD])
            })
            .map(|index| index.name.clone());
        let vector_indexes = chunks
            .indexes
            .iter()
            .filter(|index| {
                index.vector().is_some()
                    && index
                        .fields
                        .first()
                        .is_some_and(|field| field.name == similarity.target_field)
            })
            .map(|index| (index.id, index.name.clone()))
            .collect();
        Some(Self {
            parent: parent.name.clone(),
            chunked: chunked.clone(),
            chunks: chunks.name.clone(),
            source_index,
            vector_indexes,
            field: similarity.target_field.clone(),
            vector: similarity.vector.clone(),
            metric: crate::planner::vector_routing::scoring_metric(
                &chunks.indexes,
                &similarity.target_field,
                similarity.metric,
            )
            .engine_metric(),
            include_pending: similarity.include_pending,
            app: None,
            cutter: chunk_cutter(chunked, cutters).ok(),
        })
    }

    pub(crate) fn with_app(mut self, app: Option<AppReadCheck>) -> Self {
        self.app = app;
        self
    }

    /// Warns that this field never scores here; a scoring node calls it once, not per row.
    pub(crate) fn warn_without_cutter(&self) {
        if self.cutter.is_none() {
            tracing::warn!(
                field = %self.chunked.field_name,
                cutter = %self.chunked.cutter,
                splitter_version = self.chunked.splitter_version,
                "chunk cutter not supported on this node; this field's similarity scores are null"
            );
        }
    }

    /// The chunk hashes a live parent's current text uses.
    pub(crate) fn listed(&self, parent: &Document) -> Option<RapidHashSet<String>> {
        if parent.is_deleted() {
            return None;
        }
        self.listed_in(parent.get(&self.chunked.field_name)?.as_str()?)
    }

    /// The chunk hashes `text` cuts into.
    pub(crate) fn listed_in(&self, text: &str) -> Option<RapidHashSet<String>> {
        Some(cut_hashes(text, self.cutter.as_ref()?))
    }

    /// Whether the chunk collection's own app check lets the reader see `chunk`.
    pub(crate) async fn readable(&self, chunk: &Document) -> Result<bool> {
        match chunk.id() {
            Some(id) => app_allows(self.app.as_ref(), &id.to_string()).await,
            None => Ok(self.app.is_none()),
        }
    }

    /// A chunk's score, or `None` when it has no vector.
    pub(crate) fn score(&self, chunk: &Document) -> Result<Option<f64>> {
        let Some(vector) = stored_vector(chunk, &self.field)? else {
            return Ok(None);
        };
        if vector.len() != self.vector.len() {
            return Err(QueryError::execution(format!(
                "source and vector must be of the same length. Source: {}, Vector: {}, Field: {}.{}",
                vector.len(),
                self.vector.len(),
                self.chunks,
                self.field
            )));
        }
        score_vectors(self.metric, &vector, &self.vector).map(Some)
    }

    /// The name of the chunk vector index with ID `id`.
    pub(crate) fn vector_index_name(&self, id: u32) -> Option<&str> {
        self.vector_indexes
            .iter()
            .find(|(index_id, _)| *index_id == id)
            .map(|(_, name)| name.as_str())
    }
}

/// A chunk's vector, or `None` when it has none.
pub(super) fn stored_vector(chunk: &Document, field: &str) -> Result<Option<Vec<f64>>> {
    let Some(value) = chunk.get(field) else {
        return Ok(None);
    };
    // Through JSON, as `SimilarityNode` reads it, so both paths score alike.
    Ok(SimilarityNode::extract_vector(&normal_value_to_json(
        value,
    )?))
}

/// The documents a chunked similarity read, which explain reports.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Reads {
    pub docs: u64,
    pub fields: u64,
    pub index_lookups: u64,
}

impl Reads {
    pub(crate) fn count(&mut self, doc: &Document) {
        self.docs += 1;
        self.fields += doc.len() as u64;
    }
}
