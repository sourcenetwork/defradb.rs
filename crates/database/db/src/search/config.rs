//! Embedding client configuration (moved from `crate::database`).

/// Embedding client configuration for OpenAI-compatible endpoints.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct EmbeddingClientConfig {
    /// Fallback provider for embeddings that do not name one.
    pub provider: String,
    pub url: String,
    pub model: String,
    pub api_key: String,
    pub timeout: Option<std::time::Duration>,
}

impl std::fmt::Debug for EmbeddingClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmbeddingClientConfig")
            .field("provider", &self.provider)
            .field("url", &self.url)
            .field("model", &self.model)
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

    /// This node config under a collection's defaults: each setting the
    /// collection names replaces the node's, so a field resolves through its
    /// own value, then the collection's, then the node's.
    pub fn with_collection_defaults(mut self, defaults: &schema::VectorEmbeddingDefaults) -> Self {
        if !defaults.provider.is_empty() {
            self.provider.clone_from(&defaults.provider);
        }
        if !defaults.model.is_empty() {
            self.model.clone_from(&defaults.model);
        }
        if !defaults.url.is_empty() {
            self.url.clone_from(&defaults.url);
        }
        self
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
