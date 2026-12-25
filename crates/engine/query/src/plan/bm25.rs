//! BM25Node for injecting pre-computed full-text search relevance scores.
//!
//! Scores are computed from the inverted index at the storage layer and
//! passed to this node at construction time. The node simply looks up each
//! document's score by doc_id and injects it into the output.

use async_trait::async_trait;
use rapidhash::RapidHashMap;
use serde_json::Value as JsonValue;

use crate::document::DocumentMapping;
use crate::error::Result;
use crate::planner::{index_selection::CursorSeek, Doc, ExecInfo, PlanNode};

/// Where a node's scores come from.
pub enum Bm25Scores {
    /// The search's scores by document ID.
    ByDoc(RapidHashMap<String, f64>),
    /// The scan below read this search's matches best first, and set each
    /// document's score as it did. The count is the documents it scored.
    FromScan(u64),
}

impl Bm25Scores {
    fn scored(&self) -> u64 {
        match self {
            Self::ByDoc(scores) => scores.len() as u64,
            Self::FromScan(scored) => *scored,
        }
    }
}

/// BM25Node injects pre-computed BM25 scores into documents.
///
/// During `next()`, extracts the doc_id from each source document, looks up
/// its pre-computed score, and injects it at `score_index`.
pub struct BM25Node {
    source: Box<dyn PlanNode>,
    document_mapping: DocumentMapping,
    score_index: usize,
    query: String,
    scores: Bm25Scores,
    /// Whether a permission filter below this node hides rows from the reader.
    /// The scores hold every document the search scored, readable or not,
    /// so a reader under access control is told only of the scored rows that
    /// reached this node. They are this collection's documents (a path
    /// through a relation lifts scores onto them), so a collection without
    /// access control has none the reader cannot read.
    reads_gated: bool,
    /// Rows that reached this node with a score, over every scan the node has
    /// served: a nested search is scanned once per parent row.
    scored_rows: u64,
    current_doc: Doc,
    exec_info: ExecInfo,
}

impl BM25Node {
    pub fn new(
        source: Box<dyn PlanNode>,
        document_mapping: DocumentMapping,
        score_index: usize,
        query: String,
        scores: Bm25Scores,
        reads_gated: bool,
    ) -> Self {
        Self {
            source,
            document_mapping,
            score_index,
            query,
            scores,
            reads_gated,
            scored_rows: 0,
            current_doc: Doc::default(),
            exec_info: ExecInfo::default(),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for BM25Node {
    async fn init(&mut self) -> Result<()> {
        self.exec_info = ExecInfo::default();
        self.source.init().await
    }

    async fn start(&mut self) -> Result<()> {
        self.source.start().await
    }

    async fn next(&mut self) -> Result<bool> {
        self.exec_info.iterations += 1;

        if !self.source.next().await? {
            return Ok(false);
        }

        let mut doc = self.source.take_value();

        let found = match &self.scores {
            Bm25Scores::ByDoc(scores) => doc.doc_id().and_then(|id| scores.get(id)).copied(),
            Bm25Scores::FromScan(_) => doc
                .get(self.score_index)
                .and_then(JsonValue::as_f64)
                .filter(|score| *score > 0.0),
        };
        self.scored_rows += u64::from(found.is_some());
        let score = found.unwrap_or(0.0);

        let json_score = serde_json::Number::from_f64(score)
            .map(JsonValue::Number)
            .unwrap_or(JsonValue::Null);
        doc.set(self.score_index, json_score);

        self.current_doc = doc;
        Ok(true)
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
        // BM25 consumes all input to score/rank; bounding the scan below it
        // would drop candidates. Do not forward.
        false
    }

    fn page_info(&self) -> Option<crate::plan::CursorPageInfo> {
        self.source.page_info()
    }

    fn kind(&self) -> &'static str {
        "bm25Node"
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
        obj.insert("query".to_string(), serde_json::json!(self.query));
        // The documents the search scored, which is the work it did: a query
        // narrowed by its own filter scores that filter's documents, so this
        // stays flat as the collection grows (#4335). The score map is built
        // before access control and holds documents the reader cannot read, so
        // a reader under access control gets the scored rows that reached this
        // node instead, which are all rows it may read.
        let docs_scored = if self.reads_gated {
            self.scored_rows
        } else {
            self.scores.scored()
        };
        obj.insert("docsScored".to_string(), serde_json::json!(docs_scored));

        let child_explain = self.source.explain_execute();
        if let Some(child_obj) = child_explain.as_object() {
            for (key, value) in child_obj {
                obj.insert(key.clone(), value.clone());
            }
        }

        JsonValue::Object(obj)
    }
}
