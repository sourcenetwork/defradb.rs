//! The scan of a routed passage search: the chunks nearest to the query vector
//! that the reader may see.

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use document::Document;
use futures::future::try_join_all;
use rapidhash::{HashMapExt, RapidHashMap};
use schema::CollectionVersion;
use serde_json::Value as JsonValue;

use super::explain;
use super::nearest::Nearest;
use super::target::{stored_vector, Reads};
use super::widen::{Candidates, GaveUp, Widened, Widening};
use crate::doc_stream::DocStream;
use crate::document::{document_to_plan_doc, DocumentMapping};
use crate::error::Result;
use crate::fetcher::DocFetcher;
use crate::plan::chunk_parent::ChunkFields;
use crate::plan::chunk_read::ChunkReadCheck;
use crate::plan::similarity::score_vectors;
use crate::planner::vector_routing::VectorRoute;
use crate::planner::{Doc, ExecInfo, PlanNode};

/// The chunks read and checked together, between two yields.
const PAGE_CHUNKS: usize = 16;

/// The scan of a routed passage search. It checks every chunk itself, so no
/// node above it drops a row and the page it fills stays full.
pub struct ChunkPassageScanNode {
    collection: CollectionVersion,
    mapping: DocumentMapping,
    route: VectorRoute,
    /// The embedding the query scores.
    field: String,
    metric: defra_core::vector::Metric,
    check: ChunkReadCheck,
    fetcher: Arc<dyn DocFetcher>,
    rows: VecDeque<Document>,
    searched: bool,
    gave_up: Option<GaveUp>,
    current: Doc,
    exec_info: ExecInfo,
}

impl ChunkPassageScanNode {
    pub(crate) fn new(
        collection: CollectionVersion,
        mapping: DocumentMapping,
        route: VectorRoute,
        field: String,
        metric: defra_core::vector::Metric,
        check: ChunkReadCheck,
        fetcher: Arc<dyn DocFetcher>,
    ) -> Self {
        Self {
            collection,
            mapping,
            route,
            field,
            metric,
            check: check.with_hash_seeks(PAGE_CHUNKS),
            fetcher,
            rows: VecDeque::new(),
            searched: false,
            gave_up: None,
            current: Doc::default(),
            exec_info: ExecInfo::default(),
        }
    }

    fn score(&self, chunk: &Document) -> Result<Option<f64>> {
        stored_vector(chunk, &self.field)?
            .map(|vector| score_vectors(self.metric, &vector, &self.route.query_vector))
            .transpose()
    }

    /// Counts the search for explain. Under read rules the counts come from
    /// the rows alone, so they tell nothing of the chunks the reader may not see.
    fn report(&mut self, reads: Reads, searched: Widened) {
        self.searched = searched.searches > 0;
        if !self.check.has_rules() {
            self.exec_info.docs_fetched = reads.docs;
            self.exec_info.fields_fetched = reads.fields;
            self.exec_info.indexes_fetched = searched.searches;
            self.gave_up = searched.gave_up;
            return;
        }
        let mut shown = Reads::default();
        self.rows.iter().for_each(|row| shown.count(row));
        self.exec_info.docs_fetched = shown.docs;
        self.exec_info.fields_fetched = shown.fields;
        self.exec_info.indexes_fetched = shown.docs.min(1);
        self.gave_up = None;
    }
}

/// A chunk of a page, with its document ID and whether it may show.
struct Checked {
    id: String,
    chunk: Document,
    allowed: bool,
}

/// The passages found so far.
struct Passages<'a> {
    node: &'a ChunkPassageScanNode,
    /// What the check decided on each chunk the search read, at most its
    /// budget, so the fallback asks about none of them again.
    decided: RapidHashMap<String, bool>,
    /// An approximate index can find a nearer chunk in a wider search, so all
    /// the chunks found compete for the page.
    best: Nearest<Document>,
    reads: Reads,
}

impl Passages<'_> {
    /// Adds the stream's chunks that may show.
    async fn fill(&mut self, stream: &mut dyn DocStream) -> Result<()> {
        while let Some(page) = self.next_page(stream).await? {
            for Checked { id, chunk, allowed } in page {
                self.decided.insert(id, allowed);
                if allowed {
                    self.best.add(self.node.score(&chunk)?, chunk);
                }
            }
        }
        Ok(())
    }

    /// Checks and scores every chunk, keeping the best that may show.
    async fn every_chunk(&mut self) -> Result<Vec<Document>> {
        let mut stream = self
            .node
            .fetcher
            .stream_all_with_deleted(&self.node.collection.name, false)
            .await?;
        let best = self.best_of(stream.as_mut()).await;
        let closed = stream.close().await;
        let best = best?;
        closed?;
        Ok(best)
    }

    async fn best_of(&mut self, stream: &mut dyn DocStream) -> Result<Vec<Document>> {
        let mut nearest = Nearest::new(self.node.route.k);
        while let Some(page) = self.next_page(stream).await? {
            for Checked { chunk, .. } in page.into_iter().filter(|checked| checked.allowed) {
                nearest.add(self.node.score(&chunk)?, chunk);
            }
        }
        Ok(nearest.into_rows())
    }

    /// The stream's next page of chunks, checked together, or `None` at its end.
    async fn next_page(&mut self, stream: &mut dyn DocStream) -> Result<Option<Vec<Checked>>> {
        let mut page = Vec::with_capacity(PAGE_CHUNKS);
        while page.len() < PAGE_CHUNKS {
            let Some((chunk, deleted)) = stream.next().await? else {
                break;
            };
            self.reads.count(&chunk);
            if let Some(id) = chunk.id().filter(|_| !deleted).map(ToString::to_string) {
                page.push((id, chunk));
            }
        }
        if page.is_empty() {
            return Ok(None);
        }
        let verdicts = try_join_all(page.iter().map(|(id, chunk)| self.verdict(id, chunk))).await?;
        workers::yield_now().await;
        let checked = page
            .into_iter()
            .zip(verdicts)
            .map(|((id, chunk), allowed)| Checked { id, chunk, allowed })
            .collect();
        Ok(Some(checked))
    }

    async fn verdict(&self, id: &str, chunk: &Document) -> Result<bool> {
        match self.decided.get(id) {
            Some(allowed) => Ok(*allowed),
            None => {
                let row = ChunkFields::from_document(chunk);
                self.node.check.allows(id, row).await
            }
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Candidates for Passages<'_> {
    async fn take(&mut self, fresh: &[u64]) -> Result<usize> {
        let mut stream = self
            .node
            .fetcher
            .stream_by_doc_short_ids(&self.node.collection.name, fresh, false)
            .await?;
        let filled = self.fill(stream.as_mut()).await;
        let closed = stream.close().await;
        filled?;
        closed?;
        Ok(self.best.len())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for ChunkPassageScanNode {
    async fn init(&mut self) -> Result<()> {
        self.exec_info = ExecInfo::default();
        let mut passages = Passages {
            node: self,
            decided: RapidHashMap::new(),
            best: Nearest::new(self.route.k),
            reads: Reads::default(),
        };
        let searched = Widening {
            fetcher: self.fetcher.as_ref(),
            chunks: &self.collection.name,
            index_id: self.route.index_id,
            vector: &self.route.query_vector,
            k: self.route.k,
            include_pending: self.route.include_pending,
        }
        .run(&mut passages)
        .await?;
        let left_out_pending = searched.left_out_pending;
        let rows = match searched.gave_up {
            Some(_) if !searched.left_out_pending => passages.every_chunk().await?,
            _ => passages.best.into_rows(),
        };
        let reads = passages.reads;
        self.rows = rows.into();
        self.report(reads, searched);
        if left_out_pending {
            self.gave_up = None;
        }
        Ok(())
    }

    async fn start(&mut self) -> Result<()> {
        Ok(())
    }

    async fn next(&mut self) -> Result<bool> {
        self.exec_info.iterations += 1;
        let Some(chunk) = self.rows.pop_front() else {
            return Ok(false);
        };
        self.current = document_to_plan_doc(&chunk, &self.mapping)?;
        Ok(true)
    }

    fn value(&self) -> &Doc {
        &self.current
    }

    async fn close(&mut self) -> Result<()> {
        self.rows.clear();
        Ok(())
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        None
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.mapping
    }

    fn kind(&self) -> &'static str {
        "scanNode"
    }

    fn explain_inner(&self) -> JsonValue {
        explain::scan(&self.collection)
    }

    fn exec_info(&self) -> ExecInfo {
        self.exec_info.clone()
    }

    fn explain_execute_inner(&self) -> JsonValue {
        let index = self
            .collection
            .indexes
            .iter()
            .find(|index| self.searched && index.id == self.route.index_id)
            .map(|index| index.name.as_str());
        explain::routed_scan(&self.exec_info, index, self.gave_up)
    }
}
