//! Planning the read check of a `@chunk` collection, and its passage search
//! through the vector index.

use schema::CollectionVersion;

use super::builder::Planner;
use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::Select;
use crate::plan::{AcpReadCheck, ChunkGate, ChunkPassageScanNode, ChunkReadCheck};
use crate::planner::chunk_similarity::routed_similarity;
use crate::planner::vector_routing::{scoring_metric, VectorRoute};
use crate::planner::PlanNode;

impl Planner {
    /// The check every read of `chunks` goes through, when it is a chunk collection.
    pub(super) fn chunk_read_check(&self, chunks: &CollectionVersion) -> Option<ChunkReadCheck> {
        let source = chunks.chunk_of.as_ref()?;
        let parent = self.get_collection(&source.collection);
        let parent_acp = parent
            .as_deref()
            .and_then(|parent| self.acp_read(parent))
            .map(|read| {
                AcpReadCheck::from_read(
                    read,
                    self.acp_registration_projection.clone(),
                    self.retry_inputs.clone(),
                )
            });
        let parent_app = parent.as_deref().and_then(|parent| self.app_read(parent));
        let gate = ChunkGate::new(
            self.fetcher.clone(),
            chunks,
            parent.as_deref(),
            parent_acp,
            parent_app,
            self.chunk_cuts.clone(),
            self.cutters.clone(),
        );
        Some(ChunkReadCheck::new(gate, self.app_read(chunks)))
    }

    /// The scan for `route` when it searches a chunk collection's own vector index.
    pub(super) fn passage_route_scan(
        &self,
        route: &VectorRoute,
        select: &Select,
        chunks: &CollectionVersion,
        mapping: &DocumentMapping,
    ) -> Result<Option<Box<dyn PlanNode>>> {
        let Some(check) = self.chunk_read_check(chunks) else {
            return Ok(None);
        };
        let Some(similarity) = routed_similarity(select) else {
            return Ok(None);
        };
        let fetcher = self
            .fetcher
            .clone()
            .ok_or_else(|| QueryError::internal("a routed similarity query has no fetcher"))?;
        let metric = scoring_metric(&chunks.indexes, &similarity.target_field, similarity.metric);
        Ok(Some(Box::new(ChunkPassageScanNode::new(
            chunks.clone(),
            mapping.clone(),
            route.clone(),
            similarity.target_field.clone(),
            metric.engine_metric(),
            check,
            fetcher,
        ))))
    }
}
