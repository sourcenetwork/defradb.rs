//! GraphQL query parser
//!
//! Parses GraphQL query strings into Select and Mutation operations for execution.
//!
//! This module is organized into submodules for maintainability:
//! - `parser`: Main parsing logic (entry points, field/selection parsing)
//! - `filters`: Filter argument parsing
//! - `ordering`: Order argument parsing
//! - `aggregates`: Aggregate and groupBy parsing
//! - `mutations`: Mutation operation parsing

mod aggregates;
mod cursor;
mod explain;
pub(crate) mod export;
mod filter_shape;
mod filters;
mod fragment_cycles;
pub(crate) mod fragment_depth;
pub(crate) use fragment_cycles::check_fragment_cycles;
pub mod limits;
mod mutations;
mod ordering;
mod parser;
#[cfg(any(test, not(feature = "introspection")))]
pub(crate) mod schema_names;
mod validation;
mod values;
#[cfg(test)]
mod variable_position_tests;
#[cfg(feature = "introspection")]
pub(crate) mod variable_positions;
#[cfg(any(test, not(feature = "introspection")))]
pub(crate) mod variable_positions_disabled;
mod variables;

pub use export::ExportOperation;

// Re-export everything from parser for backwards compatibility
pub use filters::parse_filter_string;
pub(crate) use limits::fragment_nesting_error;
pub use limits::{MAX_FRAGMENT_NESTING, MAX_QUERY_DEPTH, MAX_QUERY_WIDTH};
#[cfg(not(feature = "introspection"))]
pub(crate) use parser::root_fields_match;
pub(crate) use parser::{parse_document, parse_request_document};
pub use parser::{
    parse_mutations, parse_mutations_with_limits, parse_mutations_with_variables, parse_query,
    parse_query_with_limits, parse_query_with_variables, parse_request, parse_request_with_limits,
    parse_request_with_variables, selected_operation_is_mutation, ExcludedMutation, ExplainType,
    ParsedOperation,
};
pub use validation::{validate_operation, validate_parsed_operation};
