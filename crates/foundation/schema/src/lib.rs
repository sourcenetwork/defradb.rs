//! Schema definitions for DefraDB
//!
//! This crate provides types for defining document structure and CRDT types.
//! It is foundational for the query crate and document storage.
//!
//! The numeric values for FieldKind and CType match the Go DefraDB implementation
//! exactly, ensuring Rust and Go can read/write the same datastores.

mod chunk;
mod chunk_rules;
mod cid;
mod collection;
mod crdt_name;
mod ctype;
mod display;
mod embedding;
mod error;
mod field;
mod field_kind;
mod field_rename;
mod index;
mod kept;
mod name;
mod pieces;
mod pieces_rules;
mod policy;
mod policy_binding;
mod relation;
mod same_definition;
mod selector;
mod source;
mod validation;
mod vector_index_defaults;
mod vector_maintenance;
mod vector_pending_limit;
mod view_settings;

pub mod definition_validation;

pub use chunk::{
    chunk_collection_name, ChunkSource, ChunkedField, CHUNK_HASH_FIELD, CHUNK_SOURCE_CID_FIELD,
    CHUNK_SOURCE_FIELD, CHUNK_SOURCE_ID_FIELD, CHUNK_TEXT_FIELD,
};
pub use chunk_rules::{
    chunk_settings_change, chunk_settings_errors, ensure_chunk_max_chars, ensure_chunk_parent,
    ensure_chunk_settings_kept, ChunkSettingsChange, ChunkSettingsError, MIN_CHUNK_MAX_CHARS,
};
pub use cid::{
    embedding_generation_id, generate_collection_block_full,
    generate_collection_block_full_with_query, generate_collection_cid,
    generate_collection_cid_full, generate_collection_cid_full_with_query,
    generate_collection_cid_governed, generate_collection_cid_with_priority,
    generate_collection_cid_with_priority_and_heads, generate_collection_set_cid,
    generate_field_block_with_priority_and_heads, generate_field_cid,
    generate_field_cid_with_priority, generate_field_cid_with_priority_and_heads,
    generate_policy_cid, policy_commitment, BlockWithCid, Commitments,
};
pub use collection::{
    legacy_collection_short_id, CollectionBuilder, CollectionVersion, ORPHAN_COLLECTION_ID,
};
pub use crdt_name::CrdtName;
pub use ctype::CType;
pub use embedding::{
    default_url, infer_provider, resolve_settings, template_reads, with_resolved_embeddings,
    EmbeddingSettings, VectorEmbeddingDefaults, VectorEmbeddingDescription,
};
pub use error::{Result, SchemaError};
pub use field::FieldDescription;
pub use field_kind::{FieldKind, ScalarArrayKind, ScalarKind};
pub use field_rename::{
    carried_embedding, carried_fulltext, carried_index, carry_field_renames, field_renames,
    fulltext_index_name, FULLTEXT_INDEX_PREFIX,
};
pub use index::{
    DiskAnnParams, DistanceMetric, EncryptedIndexDescription, EncryptedIndexType,
    FullTextIndexDescription, HnswParams, IndexDescription, IndexKind, IndexedFieldDescription,
    IvfFlatParams, IvfPqParams, OrderedIndexDescription, SsgParams, VectorAlgorithm,
    VectorIndexDescription, DISKANN_INSERT_LIMIT, DISKANN_MAX_M, DISKANN_SLACK_PERCENT,
    DISKANN_WRITE_OVERHEAD,
};
pub use kept::{Counterpart, KeptCollections};
pub use name::{answered_field, is_name, name_refusal, query_select_refusal, returned_name};
pub use pieces::{
    PieceSettings, DEFAULT_PIECE_AVG_KIB, DEFAULT_PIECE_CUTTER, DEFAULT_PIECE_CUTTER_VERSION,
    DEFAULT_PIECE_MAX_KIB, DEFAULT_PIECE_MIN_KIB,
};
pub use pieces_rules::{
    collection_piece_settings_errors, ensure_piece_settings, ensure_piece_settings_kept,
    field_piece_settings_errors, is_blob_field, piece_fields_to_check, piece_settings_errors,
    PieceSettingsError, MAX_PIECE_KIB, MIN_PIECE_KIB,
};
pub use policy::PolicyDescription;
pub use policy_binding::{
    check_policy_bindings, check_synced_policy_bindings, related_collection, BoundRelation,
    PolicyBinding,
};
pub use same_definition::{same_definition, IfExists};
pub use selector::CollectionSelector;
pub use source::{
    query_select_json_bytes, CollectionSetDescription, CollectionSource, QuerySource,
};
pub use validation::{validate_schema, SchemaValidator};
pub use vector_maintenance::VectorIndexMaintenance;
pub use vector_pending_limit::{DeferredVectorIndexConfig, PendingLimit};
pub use view_settings::{
    ViewHeadMerge, ViewSetting, ViewSettings, ViewSourceRetention, ViewStorage,
};
