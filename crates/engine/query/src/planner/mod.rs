//! Query planner for converting operations to execution plans
//!
//! This module is organized into submodules:
//! - `builder`: Main Planner struct and plan building logic
//! - `index_selection`: Index selection algorithms
//! - `traits`: PlanNode trait and related types
//! - `mapping`: Document mapping utilities
//! - `aggregates`: Aggregate and similarity node building
//! - `joins`: Join planning utilities
//! - `cached_view_builder`: Materialized-view planning
//! - `view_builder`: Non-materialized-view planning

mod aggregates;
mod builder;
mod cached_view_builder;
mod chunk_passage;
#[cfg(test)]
mod chunk_passage_tests;
mod chunk_similarity;
pub mod index_selection;
mod joins;
mod mapping;
mod traits;
pub mod vector_routing;
mod view_builder;

pub use crate::doc::{Doc, DocFields, DocStatus};
pub use builder::{PlanResult, Planner};
pub use index_selection::{
    can_use_index, extract_field_conditions, filter_to_index_scan, select_best_index,
    ConditionValue, FieldCondition, IndexScanParams, IndexScanType, ScanValueFilter,
};
pub use traits::{ExecInfo, PlanNode};

/// Render key for a relation join, keyed by the field and target positions
/// within one selection. A single aggregate can read several different joins.
pub type AggregateInputs = rapidhash::RapidHashMap<(usize, usize), String>;
