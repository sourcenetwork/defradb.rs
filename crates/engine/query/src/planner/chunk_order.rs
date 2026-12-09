//! Planning a `context` or `page` selection on a `@chunk` collection.

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::{Requestable, Select};
use crate::plan::{single_source, ChunkOrderNode, ChunkReadCheck};
use crate::planner::builder::Planner;
use crate::planner::PlanNode;

impl Planner {
    /// Adds the node that reads a parent's text in order, when the select asks
    /// for the chunks around a chunk or a page of the text.
    pub(super) fn add_chunk_order_nodes(
        &self,
        plan: Box<dyn PlanNode>,
        select: &Select,
        mapping: &DocumentMapping,
        chunks: &schema::CollectionVersion,
        check: Option<ChunkReadCheck>,
    ) -> Result<Box<dyn PlanNode>> {
        let mut context = None;
        let mut page = None;
        for field in &select.fields {
            match field {
                Requestable::ChunkContext(requested) => context = Some(*requested),
                Requestable::ChunkPage(requested) => page = Some(requested.clone()),
                _ => {}
            }
        }
        if context.is_none() && page.is_none() {
            return Ok(plan);
        }
        let source = chunks.chunk_of.as_ref().ok_or_else(|| {
            QueryError::ChunkOrder(format!(
                "context and page need one source: filter by a single _sourceID with _eq. \
                 Collection: {}",
                chunks.name
            ))
        })?;
        let Some(parent) = self.get_collection(&source.collection) else {
            return Ok(plan);
        };
        let Some(chunked) = parent.chunked_field(&source.field_name).cloned() else {
            return Ok(plan);
        };
        let Some(parent_id) = single_source(select.filter.as_ref()) else {
            return Err(QueryError::ChunkOrder(format!(
                "context and page need one source: filter by a single _sourceID with _eq. \
                 Collection: {}",
                chunks.name
            )));
        };
        let Some(check) = check else {
            return Ok(plan);
        };
        let Some(fetcher) = self.fetcher.clone() else {
            return Ok(plan);
        };
        Ok(Box::new(ChunkOrderNode::new(
            plan,
            mapping.clone(),
            chunks,
            parent.as_ref(),
            chunked,
            parent_id,
            context,
            page,
            check,
            fetcher,
        )))
    }
}
