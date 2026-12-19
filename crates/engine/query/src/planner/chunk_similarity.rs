//! Planning a `SIMILARITY` whose embedding lives on the collection's `@chunk` collection.

use std::sync::Arc;

use schema::{CollectionVersion, IndexDescription};

use super::builder::Planner;
use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::{Requestable, Select, Similarity};
use crate::plan::chunk_similarity::{ChunkTarget, ListedInRow};
use crate::plan::{ChunkSimilarityNode, ChunkSimilarityScanNode};
use crate::planner::vector_routing::VectorRoute;
use crate::planner::PlanNode;

impl Planner {
    /// The chunk collections `collection`'s `@chunk` fields generate.
    fn chunk_collections(&self, collection: &CollectionVersion) -> Vec<Arc<CollectionVersion>> {
        collection
            .chunk_collection_names()
            .filter_map(|name| self.get_collection(&name))
            .collect()
    }

    /// What `similarity` reads, when its embedding lives on `collection`'s chunks.
    pub(super) fn chunk_target(
        &self,
        collection: &CollectionVersion,
        similarity: &Similarity,
    ) -> Option<ChunkTarget> {
        let candidates = self.chunk_collections(collection);
        let chunks = collection
            .chunk_embedding(&similarity.target_field, candidates.iter().map(Arc::as_ref))?;
        ChunkTarget::new(collection, chunks, similarity, &self.cutters)
            .map(|target| target.with_app(self.app_read(chunks)))
    }

    /// Whether an app read validator hides chunks of `collection`'s chunk collections.
    pub(super) fn chunks_gate_reads(&self, collection: &CollectionVersion) -> bool {
        self.chunk_collections(collection)
            .iter()
            .any(|chunks| self.app_gates_reads(chunks))
    }

    /// The indexes `select`'s similarities route through: those of
    /// [`similarity_indexes`](Self::similarity_indexes), except that a docID
    /// query routes through `collection`'s own only.
    pub(super) fn similarity_route_indexes(
        &self,
        select: &Select,
        collection: &CollectionVersion,
    ) -> Vec<IndexDescription> {
        // A docID query reads a few parents, and a routed search would widen to its budget.
        if select.doc_ids.is_some() {
            return collection.indexes.clone();
        }
        self.similarity_indexes(select, collection)
    }

    /// The vector indexes `select`'s similarities score through:
    /// `collection`'s own, and its chunks' vector indexes on embeddings it
    /// does not hold. A graph-only similarity the query does not route through
    /// one of them is refused, a docID query's included.
    pub(super) fn similarity_indexes(
        &self,
        select: &Select,
        collection: &CollectionVersion,
    ) -> Vec<IndexDescription> {
        let mut indexes = collection.indexes.clone();
        // Each collection validates only its own index names, so a parent's index may share
        // a chunk index's name, and a GROUP child may name that chunk index again.
        let mut held: Vec<(&str, u32)> = Vec::new();
        let candidates = self.chunk_collections(collection);
        for similarity in crate::planner::vector_routing::similarities(select) {
            let Some(chunks) = collection
                .chunk_embedding(&similarity.target_field, candidates.iter().map(Arc::as_ref))
            else {
                continue;
            };
            for index in chunks.indexes.iter().filter(|index| {
                index.vector().is_some()
                    && index
                        .fields
                        .first()
                        .is_some_and(|field| field.name == similarity.target_field)
            }) {
                if !held
                    .iter()
                    .any(|(name, id)| *name == chunks.name && *id == index.id)
                {
                    held.push((&chunks.name, index.id));
                    indexes.push(index.clone());
                }
            }
        }
        indexes
    }

    /// The parent scan for `route` when its similarity's embedding lives on the chunks.
    pub(super) fn chunk_route_scan(
        &self,
        route: &VectorRoute,
        select: &Select,
        collection: &CollectionVersion,
        mapping: &DocumentMapping,
    ) -> Result<Option<Box<dyn PlanNode>>> {
        let Some(similarity) = routed_similarity(select) else {
            return Ok(None);
        };
        let Some(mut target) = self.chunk_target(collection, similarity) else {
            return Ok(None);
        };
        // The routed index decides, as it does for a single-vector field: one
        // that keeps no pending writes answers as the default does.
        target.include_pending = route.include_pending;
        let fetcher = self
            .fetcher
            .clone()
            .ok_or_else(|| QueryError::internal("a routed similarity query has no fetcher"))?;
        let scan = ChunkSimilarityScanNode::new(
            collection.clone(),
            mapping.clone(),
            target,
            route.index_id,
            route.k,
            similarity_slot(mapping, similarity)?,
            fetcher,
        );
        Ok(Some(Box::new(scan)))
    }

    /// Adds a [`ChunkSimilarityNode`] for each similarity whose embedding lives
    /// on `collection`'s chunks, scoring each row by its best listed chunk.
    pub(super) fn add_chunk_similarity_nodes(
        &self,
        mut plan: Box<dyn PlanNode>,
        select: &Select,
        mapping: &DocumentMapping,
        collection: &CollectionVersion,
    ) -> Result<Box<dyn PlanNode>> {
        for field in &select.fields {
            let Requestable::Similarity(similarity) = field else {
                continue;
            };
            let Some(target) = self.chunk_target(collection, similarity) else {
                continue;
            };
            let similarity_index = similarity_slot(mapping, similarity)?;
            let in_row = mapping
                .first_index_of_name(&target.chunked.field_name)
                .map(|text| ListedInRow { text })
                .ok_or_else(|| {
                    QueryError::internal(format!(
                        "the rows of {} don't hold {}'s text",
                        collection.name, target.chunked.field_name
                    ))
                })?;
            plan = Box::new(ChunkSimilarityNode::new(
                plan,
                mapping.clone(),
                similarity_index,
                target,
                self.fetcher.clone(),
                in_row,
            ));
        }
        Ok(plan)
    }
}

/// The similarity a routed select ranks by, the only one it has.
pub(super) fn routed_similarity(select: &Select) -> Option<&Similarity> {
    select.fields.iter().find_map(|field| match field {
        Requestable::Similarity(similarity) => Some(similarity),
        _ => None,
    })
}

/// Where `similarity`'s score goes in a row.
pub(super) fn similarity_slot(mapping: &DocumentMapping, similarity: &Similarity) -> Result<usize> {
    mapping
        .try_find_index_from_render_key(similarity.output_name())
        .ok_or_else(|| {
            QueryError::internal(format!(
                "similarity output '{}' not found in mapping render keys",
                similarity.output_name()
            ))
        })
}

#[cfg(test)]
#[path = "chunk_similarity_tests.rs"]
mod tests;
