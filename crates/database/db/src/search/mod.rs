//! Vector search, embeddings and hybrid BM25 + dense retrieval.

pub(crate) mod async_embedding;
mod config;
pub mod dense;
pub mod embedding;

#[cfg(target_arch = "wasm32")]
pub use async_embedding::DrainSleep;
pub use async_embedding::{EmbeddingBacklog, DEFAULT_PENDING_EMBEDDING_CAP};
pub use config::EmbeddingClientConfig;
pub use dense::{
    hybrid_search_dense, require_query_success, DenseHybridSearchHit, DenseHybridSearchRequest,
    DenseHybridSearchResponse,
};
pub use embedding::{embed_text, set_embedding};
