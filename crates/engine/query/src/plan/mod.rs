//! Query plan nodes implementing the Volcano Iterator Model

pub mod aggregate;
mod alldocs;
mod bm25;
mod cached_view_fetcher;
pub(crate) mod chunk_gate;
mod chunk_once;
mod chunk_parent;
mod chunk_read;
pub(crate) mod chunk_similarity;
mod cursor;
mod function_field;
mod general_join;
pub mod groupby;
pub(crate) mod grouped_similarity;
mod index_scan;
pub mod lens_node;
mod limit;
pub mod mutation;
mod orderby;
mod orphan;
mod permission_filter;
mod read_gate;
pub(crate) mod row_key;
mod scan;
mod se_filter;
mod select;
mod sequence;
mod similarity;
mod type_join;
pub mod view;
mod view_blobs;
pub mod view_cache;
mod view_rows;

use crate::mapper::Filter;
pub use aggregate::{
    AverageNode, AvgSourceMeta, CountNode, CountSourceMeta, MaxNode, MaxSourceMeta, MinNode,
    MinSourceMeta, SumNode, SumSourceMeta,
};
pub use alldocs::AllDocsNode;
pub use bm25::BM25Node;
pub use cached_view_fetcher::CachedViewFetcher;
pub(crate) use chunk_gate::{get_projected, ChunkGate};
pub(crate) use chunk_once::source_index as chunk_source_index;
pub use chunk_parent::ChunkCutStats;
pub(crate) use chunk_parent::{chunk_fields, parent_fields, ChunkCutCache, ChunkFields};
pub(crate) use chunk_read::ChunkReadCheck;
pub use chunk_similarity::{ChunkPassageScanNode, ChunkSimilarityNode, ChunkSimilarityScanNode};
pub use cursor::{CursorDirection, CursorNode, CursorPageInfo};
pub(crate) use function_field::{
    declared_function_fields, extend_mapping as extend_function_field_mapping,
    AuthorizedFunctionFields, AuthorizedFunctionFieldsHandle,
};
pub(crate) use general_join::node::GeneralJoinFields;
pub use general_join::GeneralJoinNode;
pub use groupby::{ChildSelectMeta, DocumentGroup, GroupAlias, GroupByNode, InnerAggregateDef};
pub use index_scan::IndexScanNode;
pub use lens_node::LensNode;
pub use limit::LimitNode;
pub use mutation::{
    AddInput, AddNode, DeleteNode, UpdateInput, UpdateNode, UpsertAction, UpsertInput, UpsertNode,
};
pub use orderby::OrderByNode;
pub use orphan::{new_shared_yielded_ids, OrphanNode, SharedYieldedIds};
pub(crate) use permission_filter::AcpReadCheck;
pub use permission_filter::{AcpRead, PermissionFilterNode};
pub(crate) use read_gate::ReadGate;
pub use scan::ScanNode;
pub use se_filter::{SEFilterCondition, SEFilterNode};
pub use select::SelectNode;
pub use sequence::SequenceNode;
pub use similarity::SimilarityNode;
pub use type_join::{
    compare_json_values, resolve_nested_field, JoinDirection, JoinSide, RelationFilter,
    TypeJoinMany, TypeJoinOne,
};
pub use view::ViewNode;
pub(crate) use view_blobs::ViewBlobsNode;
pub(crate) use view_rows::ViewRowsNode;

/// Strip `_docID` conditions from filter for explain output.
/// Go handles docIDs as prefix scans and strips them from filter display.
/// This handles `_docID` at any nesting level within `_and`/`_or` arrays.
pub(crate) fn strip_docid_from_filter(filter: &Filter) -> serde_json::Value {
    filter.to_explain_json_without_docid()
}
