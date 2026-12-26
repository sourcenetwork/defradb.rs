//! Embedding client configuration (moved from `crate::database`).

/// Embedding client configuration for OpenAI-compatible endpoints.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct EmbeddingClientConfig {
    /// The node's provider, URL and model: the last layer a field resolves
    /// through, and all a query with no vector field has.
    pub provider: String,
    pub url: String,
    pub model: String,
    pub api_key: String,
    pub timeout: Option<std::time::Duration>,
    /// The defaults of the collection a field belongs to: the layer between
    /// the field's own settings and the node's.
    pub collection: schema::VectorEmbeddingDefaults,
}

impl std::fmt::Debug for EmbeddingClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmbeddingClientConfig")
            .field("provider", &self.provider)
            .field("url", &self.url)
            .field("model", &self.model)
            .field("collection", &self.collection)
            .field("api_key_configured", &!self.api_key.is_empty())
            .finish()
    }
}

impl EmbeddingClientConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = url.into();
        self
    }

    pub fn with_provider(mut self, provider: impl Into<String>) -> Self {
        self.provider = provider.into();
        self
    }

    /// This node config for a field of a collection with `defaults`: a field
    /// naming no setting resolves through the collection's before the
    /// node's, each layer as one bundle (`schema::resolve_settings`).
    pub fn with_collection_defaults(mut self, defaults: &schema::VectorEmbeddingDefaults) -> Self {
        self.collection.clone_from(defaults);
        self
    }

    /// The node's settings as one layer for `schema::resolve_settings`.
    pub fn node_settings(&self) -> schema::EmbeddingSettings<'_> {
        schema::EmbeddingSettings {
            provider: &self.provider,
            model: &self.model,
            url: &self.url,
        }
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = api_key.into();
        self
    }

    /// How long one query-embedding request may take; unset, 30 seconds.
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}
