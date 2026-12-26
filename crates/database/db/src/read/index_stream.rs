use std::sync::Arc;

use async_trait::async_trait;
use datastore::NamespaceView;
use document::Document;
use lens::TransformStore;
use query::doc_stream::DocStream;
use query::error::{QueryError, Result};
use query::planner::index_selection::{IndexScanParams, IndexScanType};
use rapidhash::{HashSetExt, RapidHashSet};
use storage::index::{IndexIterator, RangeIterator};

use crate::collection::Collection;
use crate::error::index_read_query_error;
use crate::index::IndexManager;

pub(crate) struct IndexDocStream {
    collection: Collection,
    datastore: NamespaceView,
    systemstore: NamespaceView,
    iter: RangeIterator,
    params: IndexScanParams,
    seen: RapidHashSet<u64>,
    show_deleted: bool,
    fetched: u64,
    exhausted: bool,
    projection: Option<query::fetcher::FieldProjection>,
}

impl IndexDocStream {
    pub(crate) fn supports(params: &IndexScanParams) -> bool {
        params.limit.is_none()
            && params.offset == 0
            && matches!(
                params.scan_type,
                IndexScanType::PrefixScan { .. } | IndexScanType::RangeScan { .. }
            )
    }

    pub(crate) async fn open(
        collection: Collection,
        datastore: NamespaceView,
        systemstore: NamespaceView,
        lens_store: &Arc<dyn TransformStore>,
        params: &IndexScanParams,
        show_deleted: bool,
    ) -> Result<Self> {
        let manager = IndexManager::from_indexes(
            collection.resolved_root_id(),
            collection.schema(),
            collection.write_indexes(),
            collection.crdts(),
        )
        .map_err(|e| QueryError::execution(e.to_string()))?;
        let index = manager
            .read_index_for_scan(
                &datastore,
                &systemstore,
                Some(lens_store),
                &collection,
                &params.index_name,
                params.cursor_seek.as_ref(),
            )
            .await
            .map_err(|e| index_read_query_error(e, None))?
            .ok_or_else(|| {
                QueryError::execution(format!("index '{}' not found", params.index_name))
            })?;
        let mut iter = match &params.scan_type {
            IndexScanType::PrefixScan {
                prefix_values,
                reverse,
            } => index.scan_prefix(&datastore, prefix_values, *reverse).await,
            IndexScanType::RangeScan {
                prefix_values,
                lower,
                upper,
                reverse,
            } => {
                index
                    .scan_range(
                        &datastore,
                        prefix_values,
                        lower.clone(),
                        upper.clone(),
                        *reverse,
                    )
                    .await
            }
            _ => return Err(QueryError::execution("unsupported streaming index scan")),
        }
        .map_err(|e| index_read_query_error(e, None))?;
        crate::read::seek::apply_cursor_seek_to_iterator(
            &mut iter,
            &params.cursor_seek,
            &systemstore,
            collection.resolved_root_id(),
        )
        .await?;
        Ok(Self {
            collection,
            datastore,
            systemstore,
            iter,
            params: params.clone(),
            seen: RapidHashSet::new(),
            show_deleted,
            fetched: 0,
            exhausted: false,
            projection: None,
        })
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocStream for IndexDocStream {
    async fn next(&mut self) -> Result<Option<(Document, bool)>> {
        let mut budget = workers::Budget::new(64);
        self.next_with_budget(&mut budget).await
    }

    async fn next_with_budget(
        &mut self,
        budget: &mut workers::Budget,
    ) -> Result<Option<(Document, bool)>> {
        if self.exhausted {
            return Ok(None);
        }
        loop {
            budget.spend(1).await;
            let Some(entry) = self
                .iter
                .next()
                .await
                .map_err(|e| index_read_query_error(e.into(), None))?
            else {
                break;
            };
            self.fetched += 1;
            if let Some(filter) = &self.params.value_filter {
                if let Some(value) = entry.values.first() {
                    if !filter.matches_value(value) {
                        continue;
                    }
                }
            }
            if !self.seen.insert(entry.doc_short_id) {
                continue;
            }
            let docs = self
                .collection
                .get_by_short_ids_projected(
                    &self.datastore,
                    &self.systemstore,
                    &[entry.doc_short_id],
                    self.show_deleted,
                    self.projection.as_deref(),
                )
                .await
                .map_err(|e| QueryError::execution(e.to_string()))?;
            if let Some((_, doc, deleted)) = docs.into_iter().next() {
                return Ok(Some((doc, deleted)));
            }
        }
        self.exhausted = true;
        Ok(None)
    }

    fn set_projection(&mut self, projection: query::fetcher::FieldProjection) {
        self.projection = Some(projection);
    }

    fn index_fetches(&self) -> u64 {
        self.fetched
    }

    async fn close(&mut self) -> Result<()> {
        self.exhausted = true;
        self.iter
            .close()
            .await
            .map_err(|e| index_read_query_error(e.into(), None))
    }
}
