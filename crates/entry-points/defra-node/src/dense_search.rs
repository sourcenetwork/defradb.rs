//! Thin embedded-node wrappers over the generic db dense-search primitives.

use crate::Node;
use crate::Result;

pub use db::{DenseHybridSearchHit, DenseHybridSearchRequest, DenseHybridSearchResponse};

impl Node {
    /// Embed free-form text using the node's configured embedding runtime.
    pub async fn embed_text(&self, text: &str, model: Option<&str>) -> Result<Vec<f64>> {
        Ok(db::embed_text(self.embedding_config(), text, model).await?)
    }

    /// Run dense-search v1 over an arbitrary collection. A request that
    /// names no `max_tokens` takes the vector field's `maxTokens`, so the
    /// query text is cut as the field's documents are.
    pub async fn hybrid_search_dense(
        &self,
        request: &DenseHybridSearchRequest,
    ) -> Result<DenseHybridSearchResponse> {
        let field_limit = match request.max_tokens {
            Some(_) => None,
            None => self
                .get_collection(&request.collection_name)?
                .and_then(|collection| {
                    collection
                        .vector_embeddings
                        .iter()
                        .find(|embedding| embedding.field_name == request.vector_field)
                        .and_then(|embedding| embedding.max_tokens)
                }),
        };
        let request = match field_limit {
            Some(tokens) => &DenseHybridSearchRequest {
                max_tokens: Some(tokens),
                ..request.clone()
            },
            None => request,
        };
        Ok(db::hybrid_search_dense(self.runner.as_ref(), self.embedding_config(), request).await?)
    }
}

pub(crate) fn require_success(
    response: crate::QueryResponse,
    context: &str,
) -> Result<serde_json::Value> {
    Ok(db::require_query_success(response, context)?)
}
