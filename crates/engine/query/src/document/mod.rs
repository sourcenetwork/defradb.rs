//! Document types and mapping for query results

mod convert;
mod mapping;

pub use convert::{
    document_to_plan_doc, document_to_plan_doc_with_status, documents_to_plan_docs,
    documents_with_status_to_plan_docs, DELETED_FIELD_NAME,
};
pub use mapping::{DocumentMapping, RenderKey, DOC_ID_FIELD_INDEX};

pub(crate) use convert::{filter_mapping, matches_document_filter};

/// A colon cannot occur in a requested GraphQL name. A predicate temporarily
/// owns the schema name when an output alias would otherwise replace its value.
pub(crate) const ROOT_FILTER_ALIAS: &str = "__root_filter_alias:";
