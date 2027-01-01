//! DefraDB Query Module
//!
//! This crate implements the query system for DefraDB, following the Volcano Iterator Model.
//! It provides GraphQL query parsing, planning, and execution.
//!
//! # Architecture
//!
//! ```text
//! GraphQL String → Parser → Mapper → Planner → Plan Nodes → Executor → Results
//!                                        ↓
//!                                Fetcher → Storage
//! ```
//!
//! # Main Components
//!
//! - `document`: Document mapping and field positioning
//! - `mapper`: Query types (Select, Filter, Order, Aggregate)
//! - `planner`: Plan node trait and execution info
//! - `plan`: Concrete plan node implementations

pub mod access_hooks;
pub mod blob_handle;
pub mod chunk_writes;
pub(crate) mod collection_provider;
pub mod derived_relationships;
pub(crate) mod doc;
pub mod document;
pub mod documents;
pub mod error;
#[cfg(any(test, feature = "testing"))]
pub mod explain_asserter;
pub mod json_convert;
pub mod limits;
pub mod mapper;

pub mod query_parse;
pub mod schema_gen;
pub mod sdl_parse;
pub mod select_convert;
pub(crate) mod select_decode;

pub mod executor;
pub mod rest;
pub mod runner;
pub mod sagax_bridge;
pub mod subscription;
#[cfg(test)]
pub mod test_utils;

mod blob_select;
pub mod doc_stream;
pub mod fetcher;
pub mod mutator;
mod plain_fields;
pub mod plan;
pub mod planner;
#[cfg(not(target_arch = "wasm32"))]
pub mod pooled;
pub mod txn;
pub mod update_parts;
pub mod view_shape;
mod view_source;

// Re-exports for convenience
pub use document::{DocumentMapping, RenderKey};
pub use error::{QueryError, Result, TransactionError};
pub use executor::{FilterOrigin, QueryExecutor, QueryRequest, QueryResponse, QueryResponseError};
pub use fetcher::{CollectionProvider, SchemaEpoch, StaticCollectionProvider, ViewStamp};
pub use limits::{
    max_fragment_nesting_for_stack, query_thread_stack_bytes, FragmentNestingError, QueryLimits,
    DEFAULT_MAX_BLOB_RESPONSE_BYTES, DEFAULT_MAX_FILTER_DEPTH, DEFAULT_MAX_FRAGMENT_NESTING,
    DEFAULT_MAX_JOIN_ROWS, DEFAULT_MAX_QUERY_DEPTH, DEFAULT_MAX_QUERY_WIDTH,
};
pub use mapper::{Filter, Mutation, MutationType, Select};
pub use mutator::{
    BroadcastStatus, CollectionTruncator, CreateResult, DeleteResult, DocMutator, MutationBatch,
    MutationBatchController, UpdateResult,
};
pub use plan::{
    AddInput, AddNode, DeleteNode, JoinDirection, JoinSide, LimitNode, ScanNode, SelectNode,
    TypeJoinMany, TypeJoinOne, UpdateInput, UpdateNode, UpsertAction, UpsertInput, UpsertNode,
};
pub use planner::{Doc, DocStatus, ExecInfo, PlanNode, Planner};
pub use query_parse::{
    parse_filter_string, parse_mutations, parse_mutations_with_limits, parse_query,
    parse_query_with_limits, parse_request, parse_request_with_limits,
    selected_operation_is_mutation, ExplainType, ParsedOperation,
};
pub use rest::{
    CollectionDocIdsPage, CollectionDocIdsPagination, RestError, RestOperations,
    RestOperationsImpl, RestResult,
};
pub use runner::{DocFetcher, FetchByIdsResult, QueryRunner, SeQueryTransport};
pub use sdl_parse::{parse_sdl, parse_sdl_with_known_collections};
pub use select_convert::select_to_go_json;
pub use txn::{
    txn_job, NoOpTransactionRegistry, SharedTurn, TransactionContext, TransactionGuard,
    TransactionHandle, TransactionRegistry, TxnJob, TxnOutput, TxnTurn,
};
pub use view_source::{select_blob_members, shared_blob_member, SourceCollections};

pub mod prepared;

pub mod owners;
