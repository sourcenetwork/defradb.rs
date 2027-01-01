//! Thin embedded-node wrappers over the generic db dense-search primitives.

use crate::Node;
use crate::Result;

pub use db::{DenseHybridSearchHit, DenseHybridSearchRequest, DenseHybridSearchResponse};

impl Node {
    /// Embed free-form text using the node's configured embedding runtime.
    pub async fn embed_text(&self, text: &str, model: Option<&str>) -> Result<Vec<f64>> {
        Ok(db::embed_text(self.embedding_config(), text, model).await?)
    }

    /// Run dense-search v1 over an arbitrary collection. The query text
    /// embeds as the vector field's documents do: with the provider, model
    /// and URL its `@embedding` resolves through its collection's defaults
    /// and then the node's, cut to its `maxTokens` unless the request names a
    /// limit. A request naming another provider or model is refused. On a
    /// parent whose `@chunk` field carries the embedding, the field is the
    /// chunk collection's.
    pub async fn hybrid_search_dense(
        &self,
        request: &DenseHybridSearchRequest,
    ) -> Result<DenseHybridSearchResponse> {
        let Some((defaults, field)) =
            self.vector_field_embedding(&request.collection_name, &request.vector_field)?
        else {
            return Ok(db::hybrid_search_dense(
                self.state().runner.as_ref(),
                self.embedding_config(),
                None,
                request,
            )
            .await?);
        };
        let config = self
            .embedding_config()
            .clone()
            .with_collection_defaults(&defaults);
        Ok(
            db::hybrid_search_dense(self.state().runner.as_ref(), &config, Some(&field), request)
                .await?,
        )
    }

    /// Embedding `field` of `collection`, or of the chunk collection that
    /// holds it when `collection` has no such field, with the defaults of
    /// the collection that holds it.
    fn vector_field_embedding(
        &self,
        collection: &str,
        field: &str,
    ) -> Result<
        Option<(
            schema::VectorEmbeddingDefaults,
            schema::VectorEmbeddingDescription,
        )>,
    > {
        let Some(collection) = self.get_collection(collection)? else {
            return Ok(None);
        };
        let embedding_of = |version: &schema::CollectionVersion| {
            version
                .vector_embeddings
                .iter()
                .find(|embedding| embedding.field_name == field)
                .map(|embedding| (version.vector_embedding_defaults.clone(), embedding.clone()))
        };
        if collection.field_by_name(field).is_some() {
            return Ok(embedding_of(&collection));
        }
        let mut chunks = Vec::new();
        for name in collection.chunk_collection_names() {
            chunks.extend(self.get_collection(&name)?);
        }
        Ok(collection
            .chunk_embedding(field, &chunks)
            .and_then(embedding_of))
    }
}

pub(crate) fn require_success(
    response: crate::QueryResponse,
    context: &str,
) -> Result<serde_json::Value> {
    Ok(db::require_query_success(response, context)?)
}
