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
    /// query text is cut as the field's documents are; on a parent whose
    /// `@chunk` field carries the embedding, that is the chunk collection's.
    pub async fn hybrid_search_dense(
        &self,
        request: &DenseHybridSearchRequest,
    ) -> Result<DenseHybridSearchResponse> {
        let field_limit = match request.max_tokens {
            Some(_) => None,
            None => {
                self.vector_field_max_tokens(&request.collection_name, &request.vector_field)?
            }
        };
        let request = match field_limit {
            Some(tokens) => &DenseHybridSearchRequest {
                max_tokens: Some(tokens),
                ..request.clone()
            },
            None => request,
        };
        Ok(db::hybrid_search_dense(
            self.state().runner.as_ref(),
            self.embedding_config(),
            request,
        )
        .await?)
    }

    /// The `maxTokens` of embedding `field` on `collection`, or on the chunk
    /// collection that holds it when `collection` has no such field.
    fn vector_field_max_tokens(&self, collection: &str, field: &str) -> Result<Option<u32>> {
        let Some(collection) = self.get_collection(collection)? else {
            return Ok(None);
        };
        let limit_of = |version: &schema::CollectionVersion| {
            version
                .vector_embeddings
                .iter()
                .find(|embedding| embedding.field_name == field)
                .and_then(|embedding| embedding.max_tokens)
        };
        if collection.field_by_name(field).is_some() {
            return Ok(limit_of(&collection));
        }
        let mut chunks = Vec::new();
        for name in collection.chunk_collection_names() {
            chunks.extend(self.get_collection(&name)?);
        }
        Ok(collection
            .chunk_embedding(field, &chunks)
            .and_then(limit_of))
    }
}

pub(crate) fn require_success(
    response: crate::QueryResponse,
    context: &str,
) -> Result<serde_json::Value> {
    Ok(db::require_query_success(response, context)?)
}
