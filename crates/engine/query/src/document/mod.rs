//! Document types and mapping for query results

mod convert;
mod deferred_bytes;
mod mapping;

pub use convert::{
    document_to_plan_doc, document_to_plan_doc_with_status, documents_to_plan_docs,
    documents_with_status_to_plan_docs, DELETED_FIELD_NAME,
};
pub(crate) use mapping::HANDLE;
pub use mapping::{project_blob, project_blob_partial};
pub use mapping::{BlobBytes, BlobRead, DocumentMapping, RenderKey, DOC_ID_FIELD_INDEX};

pub(crate) use convert::{filter_mapping, matches_document_filter};
pub(crate) use deferred_bytes::{
    deferred_len, fill, local_of, local_placeholder, placeholder, slice_of,
};
