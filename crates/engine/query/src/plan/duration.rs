//! `DurationNode`, which computes the time between two dates of each document.

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset};
use serde_json::Value as JsonValue;

use crate::date_maths::{DurationEnd, DurationSpec};
use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::planner::{index_selection::CursorSeek, Doc, ExecInfo, PlanNode};

/// Stores, for each document from the source, the duration it measures at the
/// slot the query reads it from. A document whose date is null gets null.
///
/// The moment of the request is given once, when the node is built, and is
/// never read from the clock again.
pub struct DurationNode {
    source: Box<dyn PlanNode>,
    document_mapping: DocumentMapping,
    spec: DurationSpec,
    from: Option<usize>,
    to: Option<usize>,
    now: DateTime<FixedOffset>,
    output_index: usize,
    drop_null: bool,
    current_doc: Doc,
    exec_info: ExecInfo,
}

impl DurationNode {
    /// A node that computes `spec` into `output_index`, finding the fields it
    /// reads by name in `document_mapping`.
    pub fn new(
        source: Box<dyn PlanNode>,
        document_mapping: DocumentMapping,
        spec: DurationSpec,
        now: DateTime<FixedOffset>,
        output_index: usize,
    ) -> Result<Self> {
        let moment = |end: &DurationEnd| match end {
            DurationEnd::UtcNow => Ok(None),
            DurationEnd::Field(name) => document_mapping
                .first_index_of_name(name)
                .map(Some)
                .ok_or_else(|| {
                    QueryError::internal(format!("duration field '{name}' not found in mapping"))
                }),
        };
        let from = moment(&spec.from)?;
        let to = moment(&spec.to)?;
        Ok(Self {
            source,
            document_mapping,
            spec,
            from,
            to,
            now,
            output_index,
            drop_null: false,
            current_doc: Doc::default(),
            exec_info: ExecInfo::default(),
        })
    }

    /// Passes on only the documents whose duration is a number, as the scan
    /// filter `{field: {_neq: null}}` does for the average of a field.
    pub fn dropping_null(mut self) -> Self {
        self.drop_null = true;
        self
    }

    fn value_of(&self, doc: &Doc) -> JsonValue {
        let read = |slot: Option<usize>| slot.and_then(|index| doc.get(index));
        self.spec
            .evaluate(self.now, read(self.from), read(self.to))
            .and_then(serde_json::Number::from_f64)
            .map_or(JsonValue::Null, JsonValue::Number)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for DurationNode {
    async fn init(&mut self) -> Result<()> {
        self.exec_info = ExecInfo::default();
        self.source.init().await
    }

    async fn start(&mut self) -> Result<()> {
        self.source.start().await
    }

    async fn next(&mut self) -> Result<bool> {
        self.exec_info.iterations += 1;

        loop {
            if !self.source.next().await? {
                return Ok(false);
            }

            let mut doc = self.source.take_value();
            let value = self.value_of(&doc);
            if self.drop_null && value.is_null() {
                continue;
            }
            doc.set(self.output_index, value);
            self.current_doc = doc;
            return Ok(true);
        }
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
        &self.document_mapping
    }

    fn set_cursor_seek(&mut self, seek: CursorSeek) -> bool {
        self.source.set_cursor_seek(seek)
    }

    fn set_cursor_fetch_limit(&mut self, _limit: u64) -> bool {
        // A `_alias` filter on the duration drops rows above this node, so
        // bounding the scan below it would drop candidates.
        false
    }

    fn page_info(&self) -> Option<crate::plan::CursorPageInfo> {
        self.source.page_info()
    }

    fn kind(&self) -> &'static str {
        "durationNode"
    }

    fn exec_info(&self) -> ExecInfo {
        self.exec_info.clone()
    }

    fn explain_execute_inner(&self) -> JsonValue {
        let mut obj = serde_json::Map::new();

        obj.insert(
            "iterations".to_string(),
            serde_json::json!(self.exec_info.iterations),
        );

        let child_explain = self.source.explain_execute();
        if let Some(child_obj) = child_explain.as_object() {
            for (key, value) in child_obj {
                obj.insert(key.clone(), value.clone());
            }
        }

        serde_json::Value::Object(obj)
    }
}
