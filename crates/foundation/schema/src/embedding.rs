//! Vector embedding types for AI/ML integration.
//!
//! Matches Go's VectorEmbeddingDescription in client/collection_description.go

use serde::{Deserialize, Serialize};

/// Defaults shared by the embedding fields of one collection or by every
/// collection on a node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VectorEmbeddingDefaults {
    /// The API provider for generating embeddings.
    #[serde(rename = "Provider", default, skip_serializing_if = "String::is_empty")]
    pub provider: String,

    /// The model to use for generating embeddings.
    #[serde(rename = "Model", default, skip_serializing_if = "String::is_empty")]
    pub model: String,

    /// The provider API URL.
    #[serde(rename = "URL", default, skip_serializing_if = "String::is_empty")]
    pub url: String,
}

impl VectorEmbeddingDefaults {
    /// No shared setting.
    pub fn is_empty(&self) -> bool {
        self.provider.is_empty() && self.model.is_empty() && self.url.is_empty()
    }

    /// Shared settings with explicit values in place of empty ones.
    pub fn with_missing_from(mut self, fallback: &Self) -> Self {
        if self.provider.is_empty() {
            self.provider.clone_from(&fallback.provider);
        }
        if self.model.is_empty() {
            self.model.clone_from(&fallback.model);
        }
        if self.url.is_empty() {
            self.url.clone_from(&fallback.url);
        }
        self
    }
}

/// Describes configuration for generating embedding vectors.
/// Matches Go's VectorEmbeddingDescription.
///
/// Embeddings are AI/ML specific vector representations of document content.
/// When configured, embeddings may call 3rd party APIs inline with document mutations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VectorEmbeddingDescription {
    /// Name of the field on the collection that this embedding applies to.
    #[serde(rename = "FieldName", default)]
    pub field_name: String,

    /// Fields in the parent schema used as basis for vector generation.
    #[serde(rename = "Fields", default)]
    pub fields: Vec<String>,

    /// The LLM model to use for generating embeddings.
    /// Example: "text-embedding-3-small"
    #[serde(rename = "Model", default)]
    pub model: String,

    /// The API provider for generating embeddings.
    /// Example: "openai"
    #[serde(rename = "Provider", default)]
    pub provider: String,

    /// Optional template path for formatting field values.
    /// Uses Go template syntax with field names as variables.
    #[serde(rename = "Template", default)]
    pub template: String,

    /// URL endpoint of the provider's API.
    /// Example: `https://api.openai.com/v1`
    /// If not provided, uses the default URL for the given provider.
    #[serde(rename = "URL", default)]
    pub url: String,
}

/// Whether a Go `template` reads `field`, as `.field` inside `{{ }}`.
pub fn template_reads(template: &str, field: &str) -> bool {
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let (code, after) = action_code(&rest[start + 2..]);
        let read = code.match_indices('.').any(|(at, _)| {
            let before = code[..at].chars().next_back();
            !before.is_some_and(is_name)
                && code[at + 1..]
                    .strip_prefix(field)
                    .is_some_and(|after| !after.starts_with(is_name))
        });
        if read {
            return true;
        }
        rest = after;
    }
    false
}

/// An action's code with its comments and quoted text blanked, and the
/// template after its `}}`. A `}}` inside a string doesn't end the action.
fn action_code(action: &str) -> (String, &str) {
    if action
        .trim_start_matches('-')
        .trim_start()
        .starts_with("/*")
    {
        let end = action.find("*/").map_or(action.len(), |at| at + 2);
        let close = action[end..]
            .find("}}")
            .map_or(action.len(), |at| end + at + 2);
        return (String::new(), &action[close..]);
    }
    let mut code = String::new();
    let (mut quote, mut escaped) = (None, false);
    for (at, c) in action.char_indices() {
        match quote {
            Some(open) => {
                if escaped {
                    escaped = false;
                } else if c == '\\' && open != '`' {
                    escaped = true;
                } else if c == open {
                    quote = None;
                }
                code.push(' ');
            }
            None if action[at..].starts_with("}}") => return (code, &action[at + 2..]),
            None => {
                if matches!(c, '"' | '`' | '\'') {
                    quote = Some(c);
                }
                code.push(c);
            }
        }
    }
    (code, "")
}

impl VectorEmbeddingDescription {
    /// Create a new vector embedding description.
    pub fn new(
        field_name: impl Into<String>,
        model: impl Into<String>,
        provider: impl Into<String>,
    ) -> Self {
        Self {
            field_name: field_name.into(),
            fields: Vec::new(),
            model: model.into(),
            provider: provider.into(),
            template: String::new(),
            url: String::new(),
        }
    }

    /// Add source fields for the embedding.
    pub fn with_fields(mut self, fields: Vec<String>) -> Self {
        self.fields = fields;
        self
    }

    /// Set the template.
    pub fn with_template(mut self, template: impl Into<String>) -> Self {
        self.template = template.into();
        self
    }

    /// Whether it embeds `field`, through `fields` or its template.
    pub fn reads(&self, field: &str) -> bool {
        self.fields.iter().any(|source| source == field) || template_reads(&self.template, field)
    }

    /// Set the API URL.
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = url.into();
        self
    }

    /// This field's settings with empty values filled from the collection's
    /// defaults, then the node's. A model or URL supplied by a shared default
    /// can determine the provider when no layer names one.
    pub fn with_defaults(
        mut self,
        collection: &VectorEmbeddingDefaults,
        node: &VectorEmbeddingDefaults,
    ) -> Self {
        let shared_has_config = !collection.is_empty() || !node.is_empty();
        let defaults = collection.clone().with_missing_from(node);
        if self.provider.is_empty() {
            self.provider.clone_from(&defaults.provider);
        }
        if self.model.is_empty() {
            self.model.clone_from(&defaults.model);
        }
        if self.url.is_empty() {
            self.url.clone_from(&defaults.url);
        }

        if self.provider.is_empty() && shared_has_config {
            if let Some(provider) = infer_provider(&self.model, &self.url) {
                self.provider = provider.to_string();
            }
        }
        if self.url.is_empty() && shared_has_config {
            self.url = default_url(&self.provider).unwrap_or_default().to_string();
        }
        self
    }
}

/// `collection` with each embedding field's settings resolved through the
/// collection's defaults and then `node`'s: what a write uses, and what
/// validation checks. The stored description keeps only explicit values.
pub fn with_resolved_embeddings(
    collection: &crate::CollectionVersion,
    node: &VectorEmbeddingDefaults,
) -> crate::CollectionVersion {
    let mut resolved = collection.clone();
    for embedding in &mut resolved.vector_embeddings {
        *embedding = embedding
            .clone()
            .with_defaults(&collection.vector_embedding_defaults, node);
    }
    resolved
}

/// A provider named by a model or endpoint that is unambiguous.
pub fn infer_provider(model: &str, url: &str) -> Option<&'static str> {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    // Only the host names OpenAI: `openai.com` or a subdomain of it, not a
    // host that merely contains the words.
    let authority = after_scheme.split('/').next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default();
    if host == "openai.com" || host.ends_with(".openai.com") {
        return Some("openai");
    }
    // A path names the request form before the host does: Ollama also
    // serves the OpenAI-compatible form under `/v1`.
    let path = after_scheme
        .find('/')
        .map_or("", |at| &after_scheme[at..])
        .trim_end_matches('/');
    if path.ends_with("/v1") || path.contains("/v1/") {
        return Some("openai");
    }
    if url.contains("ollama") || url.contains(":11434") {
        return Some("ollama");
    }
    if model.starts_with("text-embedding-") || model == "ada" {
        return Some("openai");
    }
    if model == "nomic-embed-text" {
        return Some("ollama");
    }
    None
}

/// A supported provider's endpoint when none is configured.
pub fn default_url(provider: &str) -> Option<&'static str> {
    match provider {
        "ollama" => Some("http://localhost:11434/api"),
        "openai" => Some("https://api.openai.com/v1"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_embedding_builder() {
        let embedding =
            VectorEmbeddingDescription::new("name_embedding", "text-embedding-3-small", "openai")
                .with_fields(vec!["name".to_string(), "description".to_string()])
                .with_url("https://api.openai.com/v1");

        assert_eq!(embedding.field_name, "name_embedding");
        assert_eq!(embedding.model, "text-embedding-3-small");
        assert_eq!(embedding.provider, "openai");
        assert_eq!(embedding.fields.len(), 2);
    }

    #[test]
    fn test_embedding_serialization() {
        let embedding =
            VectorEmbeddingDescription::new("vec_field", "text-embedding-3-small", "openai")
                .with_fields(vec!["name".to_string()]);

        let json = serde_json::to_string(&embedding).unwrap();
        assert!(json.contains("\"FieldName\""));
        assert!(json.contains("\"Model\""));
        assert!(json.contains("\"Provider\""));

        let parsed: VectorEmbeddingDescription = serde_json::from_str(&json).unwrap();
        assert_eq!(embedding, parsed);
    }

    #[test]
    fn an_endpoint_path_names_the_request_form_before_its_host() {
        assert_eq!(
            infer_provider("nomic-embed-text", "http://localhost:11434/v1"),
            Some("openai")
        );
        assert_eq!(
            infer_provider("nomic-embed-text", "http://localhost:11434/v1/"),
            Some("openai")
        );
        assert_eq!(
            infer_provider("any", "http://localhost:11434/api"),
            Some("ollama")
        );
        assert_eq!(infer_provider("any", "http://ollama:8080"), Some("ollama"));
        // A host that only contains `openai.com` is not OpenAI's.
        assert_eq!(
            infer_provider("nomic-embed-text", "http://ollama-openai.com:11434/api"),
            Some("ollama")
        );
        assert_eq!(
            infer_provider("m", "https://api.openai.com/v1/embeddings"),
            Some("openai")
        );
        // Only the path counts: a host named `v1` says nothing.
        assert_eq!(
            infer_provider("nomic-embed-text", "http://v1/api"),
            Some("ollama")
        );
    }

    #[test]
    fn field_defaults_override_collection_defaults_that_override_node_defaults() {
        let field = VectorEmbeddingDescription::new("name_v", "field-model", "ollama")
            .with_url("https://field.example/v1");
        let collection = VectorEmbeddingDefaults {
            provider: "openai".into(),
            model: "collection-model".into(),
            url: "https://collection.example/v1".into(),
        };
        let node = VectorEmbeddingDefaults {
            provider: "ollama".into(),
            model: "node-model".into(),
            url: "https://node.example/v1".into(),
        };

        let resolved = field.with_defaults(&collection, &node);

        assert_eq!(resolved.provider, "ollama");
        assert_eq!(resolved.model, "field-model");
        assert_eq!(resolved.url, "https://field.example/v1");
    }

    #[test]
    fn shared_defaults_supply_missing_field_settings() {
        let field =
            VectorEmbeddingDescription::new("name_v", "", "").with_fields(vec!["name".into()]);

        let resolved = field.with_defaults(
            &VectorEmbeddingDefaults::default(),
            &VectorEmbeddingDefaults {
                provider: String::new(),
                model: "nomic-embed-text".into(),
                url: String::new(),
            },
        );

        assert_eq!(resolved.provider, "ollama");
        assert_eq!(resolved.model, "nomic-embed-text");
        assert_eq!(resolved.url, "http://localhost:11434/api");
    }

    #[test]
    fn a_provider_supplies_its_default_url() {
        let resolved = VectorEmbeddingDescription::new("name_v", "text-embedding-3-small", "")
            .with_defaults(
                &VectorEmbeddingDefaults {
                    provider: "openai".into(),
                    model: String::new(),
                    url: String::new(),
                },
                &VectorEmbeddingDefaults::default(),
            );

        assert_eq!(resolved.url, "https://api.openai.com/v1");
    }

    #[test]
    fn an_incomplete_field_alone_keeps_go_missing_settings_errors() {
        let resolved = VectorEmbeddingDescription::new("name_v", "nomic-embed-text", "")
            .with_defaults(
                &VectorEmbeddingDefaults::default(),
                &VectorEmbeddingDefaults::default(),
            );

        assert_eq!(resolved.provider, "");
        assert_eq!(resolved.url, "");
    }

    #[test]
    fn a_template_reads_the_fields_it_names() {
        assert!(template_reads("{{ .body }}", "body"));
        assert!(template_reads(
            "Title: {{.title}}\n{{ .body | trim }}",
            "body"
        ));
        assert!(!template_reads("{{ .bodyText }}", "body"));
        assert!(!template_reads("{{ .meta.body }}", "body"));
        assert!(!template_reads("body .body", "body"));
        assert!(!template_reads("", "body"));
    }

    #[test]
    fn a_template_reads_no_field_in_its_comments_or_strings() {
        assert!(!template_reads("{{ .title }} {{/* .body */}}", "body"));
        assert!(!template_reads("{{- /* .body */ -}}", "body"));
        assert!(!template_reads(r#"{{ printf ".body" .title }}"#, "body"));
        assert!(template_reads(r#"{{ printf "%s}}" .body }}"#, "body"));
        assert!(template_reads(r#"{{ printf "a\"}}" .body }}"#, "body"));
        assert!(template_reads("{{/* note */}}{{ .body }}", "body"));
    }
}
