use async_trait::async_trait;
use rapidhash::{HashMapExt, RapidHashMap};
use serde_json::Value as JsonValue;

use crate::document::DocumentMapping;
use crate::error::{BlobRefusal, QueryError, Result};
use crate::planner::{Doc, ExecInfo, PlanNode};

/// The fields and page that define one general join.
pub(crate) struct GeneralJoinFields {
    pub(crate) parent_field_indices: Vec<usize>,
    pub(crate) child_field_indices: Vec<usize>,
    pub(crate) child_limit: Option<u64>,
    pub(crate) child_offset: u64,
    pub(crate) output_index: usize,
    /// The most target documents the join indexes before it refuses.
    pub(crate) max_rows: usize,
}

/// The error a join whose target selection passes `max_rows` documents ends
/// with.
pub(crate) fn join_cap_error(max_rows: usize) -> QueryError {
    QueryError::execution(format!(
        "general join scanned more than {max_rows} target documents; \
         narrow the target selection with a filter"
    ))
}

/// Joins each parent document to every target document whose join fields match.
pub struct GeneralJoinNode {
    parent_plan: Box<dyn PlanNode>,
    child_plan: Box<dyn PlanNode>,
    document_mapping: DocumentMapping,
    child_mapping: DocumentMapping,
    fields: GeneralJoinFields,
    child_cache: RapidHashMap<String, Vec<Doc>>,
    current_doc: Doc,
    cache_built: bool,
    initialized: bool,
    exec_info: ExecInfo,
}

impl GeneralJoinNode {
    pub(crate) fn new(
        parent_plan: Box<dyn PlanNode>,
        child_plan: Box<dyn PlanNode>,
        document_mapping: DocumentMapping,
        child_mapping: DocumentMapping,
        fields: GeneralJoinFields,
    ) -> Self {
        Self {
            parent_plan,
            child_plan,
            document_mapping,
            child_mapping,
            fields,
            child_cache: RapidHashMap::new(),
            current_doc: Doc::default(),
            cache_built: false,
            initialized: false,
            exec_info: ExecInfo::default(),
        }
    }

    fn join_key(doc: &Doc, indices: &[usize]) -> Option<String> {
        let values: Option<Vec<&JsonValue>> = indices
            .iter()
            .map(|index| doc.get(*index).filter(|value| !value.is_null()))
            .collect();
        let values = values?;
        serde_json::to_string(&values).ok()
    }

    async fn build_cache(&mut self) -> Result<()> {
        if self.cache_built {
            return Ok(());
        }

        self.child_cache.clear();
        if let Err(error) = self.child_plan.init().await {
            let _ = self.child_plan.close().await;
            return Err(error);
        }
        if let Err(error) = self.child_plan.start().await {
            let _ = self.child_plan.close().await;
            return Err(error);
        }

        let mut scanned = 0usize;
        loop {
            let next = match self.child_plan.next().await {
                Ok(next) => next,
                Err(error) => {
                    // A scan that failed still holds what it opened: close it,
                    // but the refusal the caller sees is the scan's own.
                    let _ = self.child_plan.close().await;
                    return Err(error);
                }
            };
            if !next {
                break;
            }
            scanned += 1;
            if scanned > self.fields.max_rows {
                let _ = self.child_plan.close().await;
                tracing::warn!(
                    max_rows = self.fields.max_rows,
                    "general join refused: its target selection is over the row cap"
                );
                return Err(join_cap_error(self.fields.max_rows));
            }

            let child = self.child_plan.take_value();
            if let Some(key) = Self::join_key(&child, &self.fields.child_field_indices) {
                self.child_cache.entry(key).or_default().push(child);
            }
        }

        self.child_plan.close().await?;
        self.cache_built = true;
        Ok(())
    }

    fn attach_children(&self, parent: &mut Doc) {
        let children = Self::join_key(parent, &self.fields.parent_field_indices)
            .and_then(|key| self.child_cache.get(&key))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let offset = usize::try_from(self.fields.child_offset).unwrap_or(usize::MAX);
        let limit = self
            .fields
            .child_limit
            .map(|limit| usize::try_from(limit).unwrap_or(usize::MAX))
            .unwrap_or(usize::MAX);
        let children = children.iter().skip(offset).take(limit).collect::<Vec<_>>();

        let mut refusals: Vec<BlobRefusal> = Vec::new();
        let children = children
            .iter()
            .map(|child| {
                let (rendered, child_refusals) = self.child_mapping.render_child_to_json(child);
                refusals.extend(child_refusals);
                rendered
            })
            .collect();
        parent.set(self.fields.output_index, JsonValue::Array(children));
        parent.refuse(self.fields.output_index, refusals);
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for GeneralJoinNode {
    async fn init(&mut self) -> Result<()> {
        self.exec_info = ExecInfo::default();
        self.cache_built = false;
        self.build_cache().await?;
        self.parent_plan.init().await?;
        self.initialized = true;
        Ok(())
    }

    async fn start(&mut self) -> Result<()> {
        self.parent_plan.start().await
    }

    async fn next(&mut self) -> Result<bool> {
        if !self.initialized {
            return Err(QueryError::execution(
                "GeneralJoinNode.next() called before init()",
            ));
        }

        self.exec_info.iterations += 1;
        if !self.parent_plan.next().await? {
            return Ok(false);
        }

        let mut parent = self.parent_plan.take_value();
        self.attach_children(&mut parent);
        self.current_doc = parent;
        Ok(true)
    }

    fn value(&self) -> &Doc {
        &self.current_doc
    }

    fn take_value(&mut self) -> Doc {
        std::mem::take(&mut self.current_doc)
    }

    async fn close(&mut self) -> Result<()> {
        self.parent_plan.close().await?;
        self.child_cache.clear();
        self.cache_built = false;
        self.initialized = false;
        Ok(())
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        Some(self.parent_plan.as_ref())
    }

    fn set_parent_drain(&mut self, draining: bool) {
        self.parent_plan.set_parent_drain(draining);
    }

    async fn join_fetched(
        &mut self,
        doc: &mut Doc,
        joined: &str,
        reads: &mut ExecInfo,
    ) -> Result<bool> {
        if !self.parent_plan.join_fetched(doc, joined, reads).await? {
            return Ok(false);
        }
        self.build_cache().await?;
        self.attach_children(doc);
        Ok(true)
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.document_mapping
    }

    fn kind(&self) -> &'static str {
        "generalJoin"
    }

    fn exec_info(&self) -> ExecInfo {
        self.exec_info.clone()
    }
}

#[cfg(test)]
#[path = "node_tests.rs"]
mod tests;
