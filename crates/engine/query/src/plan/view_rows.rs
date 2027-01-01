//! The rows of a view's source query, finished as the query runner finishes
//! a query's rows (relation aggregates, nested `limit` and `offset`) before
//! the view renames them or feeds them to its lens
//! (`defra.view.stored_query`). It adds nothing to the explain output.

use async_trait::async_trait;
use serde_json::Value as JsonValue;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::planner::{Doc, ExecInfo, PlanNode};
use crate::runner::{doc_to_json_with_refusals, RelationRowFinish};

pub(crate) struct ViewRowsNode {
    source: Box<dyn PlanNode>,
    mapping: DocumentMapping,
    finish: RelationRowFinish,
    current_doc: Doc,
}

impl ViewRowsNode {
    pub(crate) fn new(
        source: Box<dyn PlanNode>,
        mapping: DocumentMapping,
        finish: RelationRowFinish,
    ) -> Self {
        Self {
            source,
            mapping,
            finish,
            current_doc: Doc::default(),
        }
    }

    /// `doc` with each rendered field replaced by its finished value; `None`
    /// when the query's filter on an aggregate leaves the row out
    /// (`defra.view.stored_query.aggregate_filter`).
    fn finished(&self, mut doc: Doc) -> Result<Option<Doc>> {
        // `doc` keeps its refusals, for whoever answers it.
        let row = doc_to_json_with_refusals(doc.deep_clone(), &self.mapping, &mut Vec::new())?;
        let Some(finished) = self.finish.finish(vec![row])?.pop() else {
            return Ok(None);
        };
        let JsonValue::Object(finished) = finished else {
            return Err(QueryError::internal(
                "a view source row did not finish as an object",
            ));
        };
        for render_key in &self.mapping.render_keys {
            if let Some(value) = finished.get(&render_key.key) {
                doc.set(render_key.index, value.clone());
            }
        }
        Ok(Some(doc))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for ViewRowsNode {
    async fn init(&mut self) -> Result<()> {
        self.source.init().await
    }

    async fn start(&mut self) -> Result<()> {
        self.source.start().await
    }

    async fn next(&mut self) -> Result<bool> {
        while self.source.next().await? {
            let doc = self.source.take_value();
            if let Some(doc) = self.finished(doc)? {
                self.current_doc = doc;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn value(&self) -> &Doc {
        &self.current_doc
    }

    fn take_value(&mut self) -> Doc {
        std::mem::take(&mut self.current_doc)
    }

    async fn close(&mut self) -> Result<()> {
        self.source.close().await
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        Some(self.source.as_ref())
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.mapping
    }

    fn kind(&self) -> &'static str {
        "viewRowsNode"
    }

    fn explain(&self) -> JsonValue {
        self.source.explain()
    }

    fn explain_debug(&self) -> JsonValue {
        self.source.explain_debug()
    }

    fn explain_execute(&self) -> JsonValue {
        self.source.explain_execute()
    }

    fn exec_info(&self) -> ExecInfo {
        self.source.exec_info()
    }
}
