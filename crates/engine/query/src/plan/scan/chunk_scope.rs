use document::NormalValue;

use crate::doc_stream::{DocStream, VecStream};
use crate::error::Result;
use crate::fetcher::DocFetcher;
use crate::planner::{IndexScanParams, IndexScanType};

pub(super) async fn open_chunk_scope(
    fetcher: &dyn DocFetcher,
    collection: &str,
    index_name: &str,
    source_ids: Vec<String>,
    index_fetches: &mut u64,
) -> Result<Option<Box<dyn DocStream>>> {
    if source_ids.is_empty() {
        return Ok(Some(Box::new(VecStream::new(Vec::new()))));
    }
    let params = IndexScanParams {
        index_name: index_name.to_owned(),
        scan_type: IndexScanType::InScan {
            values: source_ids.into_iter().map(NormalValue::String).collect(),
            suffix_values: Vec::new(),
        },
        limit: None,
        offset: 0,
        value_filter: None,
        cursor_seek: None,
    };
    let candidates = fetcher.get_by_index_scan(collection, &params).await?;
    *index_fetches += candidates.raw_fetches();
    if candidates.doc_ids().is_empty() {
        return Ok(Some(Box::new(VecStream::new(Vec::new()))));
    }
    let Some(ids) = candidates.doc_short_ids() else {
        return Ok(None);
    };
    let mut ids = ids.to_vec();
    // Document storage keys preserve short-ID order. Keep the same input
    // order as a collection scan so tied scores keep their pagination.
    ids.sort_unstable();
    ids.dedup();
    fetcher
        .stream_by_doc_short_ids(collection, &ids, false)
        .await
        .map(Some)
}
