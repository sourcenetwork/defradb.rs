//! Query mapper types for converting parsed queries to internal operations

mod cursor;
mod filter;
mod input_op;
mod mutation;
mod mutation_selection;
mod types;

pub use cursor::{CursorAliases, CursorPageInfoFields, CursorParams};
pub use filter::{
    like_pattern_match, EnclosingArgument, Filter, FilterOp, FilterSource, PathStep,
    VariablePosition,
};
pub(crate) use input_op::two_ops;
pub use input_op::{split_update_input, InputOp, FIELD_OPS};
pub(crate) use mutation::parse_mutation_name_raw;
pub use mutation::{parse_mutation_name, Mutation, MutationType};
pub use mutation_selection::single_document_mutation_target;
pub use mutation_selection::valid_unaliased_doc_id_selection;
pub use types::{
    Aggregate, AggregateTarget, AggregateType, ChunkContext, ChunkPage, ChunkPageDirection, Field,
    FullTextSearch, GeneralJoin, GroupBy, Limit, OrderBy, OrderCondition, OrderDirection,
    Requestable, Select, SelectionType, Similarity, CHUNK_CONTEXT_FIELD, CHUNK_PAGE_FIELD,
};
