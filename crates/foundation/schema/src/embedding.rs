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

    /// These settings as one layer for [`resolve_settings`].
    pub fn settings(&self) -> EmbeddingSettings<'_> {
        EmbeddingSettings {
            provider: &self.provider,
            model: &self.model,
            url: &self.url,
        }
    }
}

/// The provider, model and URL of one layer (a field's `@embedding`, a
/// collection's defaults or a node's), or what a field resolves to. An empty
/// value is a setting the layer leaves unset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EmbeddingSettings<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub url: &'a str,
}

impl<'a> EmbeddingSettings<'a> {
    /// Whether this layer names any setting.
    pub fn names_any(&self) -> bool {
        !(self.provider.is_empty() && self.model.is_empty() && self.url.is_empty())
    }

    /// The provider this layer names, or the one its own model or URL infers.
    fn provider_named(&self) -> &'a str {
        match self.provider {
            "" => infer_provider(self.model, self.url).unwrap_or_default(),
            provider => provider,
        }
    }
}

/// What `field` embeds with: the settings of the nearest layer that names
/// any (the field's, else the collection's, else the node's), as one
/// bundle; a model or provider never comes from another layer. In that layer
/// a missing provider is the one its own model or URL infers, except on the
/// field, which keeps Go's missing-provider error. A missing URL is that of
/// the nearest layer below naming one whose provider is unknown or the same,
/// skipping layers that name another provider (so a collection's Ollama
/// endpoint never hides the node's OpenAI proxy); when no layer below names
/// one, the provider's default endpoint. A value still empty is a missing
/// setting for the caller to report.
pub fn resolve_settings<'a>(
    field: EmbeddingSettings<'a>,
    collection: EmbeddingSettings<'a>,
    node: EmbeddingSettings<'a>,
) -> EmbeddingSettings<'a> {
    let layers = [field, collection, node];
    let Some(chosen) = layers.iter().position(EmbeddingSettings::names_any) else {
        return EmbeddingSettings::default();
    };
    let layer = layers[chosen];
    let provider = match (layer.provider, chosen) {
        ("", 0) => "",
        _ => layer.provider_named(),
    };
    let url = match layer.url {
        "" => layers[chosen + 1..]
            .iter()
            .filter(|lower| !lower.url.is_empty())
            .find(|lower| {
                let named = lower.provider_named();
                named.is_empty() || named == provider
            })
            .map(|lower| lower.url)
            .or_else(|| default_url(provider))
            .unwrap_or_default(),
        url => url,
    };
    EmbeddingSettings {
        provider,
        model: layer.model,
        url,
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

    /// An explicit bound on what is sent to the model: a text is cut to this
    /// many characters before it is sent, and a text the provider still
    /// refuses is cut to this many UTF-8 bytes. When absent, a text is sent
    /// whole and a refused one is cut to the limit the provider or model gives.
    #[serde(rename = "MaxTokens", default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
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
            max_tokens: None,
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

    /// This field's settings as [`resolve_settings`] resolves them under the
    /// collection's defaults and the node's.
    pub fn with_defaults(
        mut self,
        collection: &VectorEmbeddingDefaults,
        node: &VectorEmbeddingDefaults,
    ) -> Self {
        let resolved = resolve_settings(self.settings(), collection.settings(), node.settings());
        let (provider, model, url) = (
            resolved.provider.to_string(),
            resolved.model.to_string(),
            resolved.url.to_string(),
        );
        self.provider = provider;
        self.model = model;
        self.url = url;
        self
    }

    /// This field's own settings as one layer for [`resolve_settings`].
    pub fn settings(&self) -> EmbeddingSettings<'_> {
        EmbeddingSettings {
            provider: &self.provider,
            model: &self.model,
            url: &self.url,
        }
    }

    /// Set the explicit input limit, in characters.
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = Some(max_tokens);
        self
    }

    /// Set the explicit input limit, in characters, when one is present.
    pub fn with_optional_max_tokens(mut self, max_tokens: Option<u32>) -> Self {
        self.max_tokens = max_tokens;
        self
    }
}

/// `collection` with each embedding field's settings resolved as one bundle
/// from the field, the collection's defaults or `node`'s: what a write uses,
/// and what validation checks. The stored description keeps only explicit
/// values.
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
    let url = url.trim();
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

impl From<&VectorEmbeddingDescription> for defra_core::VectorEmbeddingDelta {
    fn from(emb: &VectorEmbeddingDescription) -> Self {
        Self {
            field_name: emb.field_name.clone(),
            fields: emb.fields.clone(),
            model: emb.model.clone(),
            provider: emb.provider.clone(),
            template: emb.template.clone(),
            url: emb.url.clone(),
            max_tokens: emb.max_tokens,
        }
    }
}

impl From<&defra_core::VectorEmbeddingDelta> for VectorEmbeddingDescription {
    fn from(delta: &defra_core::VectorEmbeddingDelta) -> Self {
        Self {
            field_name: delta.field_name.clone(),
            fields: delta.fields.clone(),
            model: delta.model.clone(),
            provider: delta.provider.clone(),
            template: delta.template.clone(),
            url: delta.url.clone(),
            max_tokens: delta.max_tokens,
        }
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
    #[mantra_macros::req_test("defra.embedding.defaults.inference")]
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
        assert_eq!(
            infer_provider("nomic-embed-text", "http://localhost:11434/v1 "),
            Some("openai")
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
    #[mantra_macros::req_test("defra.embedding.defaults")]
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

    /// The nearest layer naming a setting is taken whole: a collection naming
    /// only an OpenAI model embeds with OpenAI at its default endpoint, not
    /// with the node's Ollama endpoint or model, and a collection whose model
    /// names no provider takes none from the node.
    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.inference")]
    fn the_nearest_layer_naming_a_setting_is_taken_whole() {
        let field =
            VectorEmbeddingDescription::new("name_v", "", "").with_fields(vec!["name".into()]);
        let collection = VectorEmbeddingDefaults {
            model: "text-embedding-3-small".into(),
            ..Default::default()
        };
        let node = VectorEmbeddingDefaults {
            provider: "ollama".into(),
            model: "nomic-embed-text".into(),
            url: "http://localhost:11434".into(),
        };

        let resolved = field.clone().with_defaults(&collection, &node);
        assert_eq!(resolved.provider, "openai");
        assert_eq!(resolved.model, "text-embedding-3-small");
        assert_eq!(resolved.url, "https://api.openai.com/v1");

        let unknown = VectorEmbeddingDefaults {
            model: "my-model".into(),
            ..Default::default()
        };
        let resolved = field.with_defaults(&unknown, &node);
        assert_eq!(resolved.provider, "");
        assert_eq!(resolved.model, "my-model");
        assert_eq!(resolved.url, "");
    }

    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults")]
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
    #[mantra_macros::req_test("defra.embedding.defaults.inference")]
    fn a_provider_supplies_its_default_url() {
        let resolved =
            VectorEmbeddingDescription::new("name_v", "text-embedding-3-small", "openai")
                .with_defaults(
                    &VectorEmbeddingDefaults::default(),
                    &VectorEmbeddingDefaults::default(),
                );

        assert_eq!(resolved.url, "https://api.openai.com/v1");
    }

    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults")]
    fn an_incomplete_field_alone_keeps_go_missing_settings_errors() {
        let resolved = VectorEmbeddingDescription::new("name_v", "nomic-embed-text", "")
            .with_defaults(
                &VectorEmbeddingDefaults::default(),
                &VectorEmbeddingDefaults::default(),
            );

        assert_eq!(resolved.provider, "");
        assert_eq!(resolved.url, "");
    }

    /// A field's own model or URL infers nothing, and a field naming any
    /// setting takes no model from another layer.
    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.inference")]
    fn a_fields_own_model_and_url_infer_nothing() {
        let unrelated = VectorEmbeddingDefaults {
            provider: String::new(),
            model: "other-model".into(),
            url: String::new(),
        };
        let field_model = VectorEmbeddingDescription::new("name_v", "nomic-embed-text", "")
            .with_defaults(&VectorEmbeddingDefaults::default(), &unrelated);
        assert_eq!(field_model.provider, "");
        assert_eq!(field_model.model, "nomic-embed-text");
        assert_eq!(field_model.url, "");

        let field_url = VectorEmbeddingDescription::new("name_v", "", "")
            .with_url("http://localhost:11434/api")
            .with_defaults(&VectorEmbeddingDefaults::default(), &unrelated);
        assert_eq!(field_url.provider, "");
        assert_eq!(field_url.model, "");
        assert_eq!(field_url.url, "http://localhost:11434/api");
    }

    /// A layer naming no URL takes the endpoint of the nearest layer below
    /// naming one only when that layer names the same provider or none;
    /// otherwise its provider's default endpoint.
    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.inference")]
    fn a_missing_url_takes_a_lower_endpoint_only_for_the_same_provider() {
        let field = VectorEmbeddingDescription::new("name_v", "m", "openai");
        let url_of = |node: VectorEmbeddingDefaults| {
            field
                .clone()
                .with_defaults(&VectorEmbeddingDefaults::default(), &node)
                .url
        };
        let node = |provider: &str, url: &str| VectorEmbeddingDefaults {
            provider: provider.into(),
            model: String::new(),
            url: url.into(),
        };
        assert_eq!(
            url_of(node("", "http://127.0.0.1:9/shift/1")),
            "http://127.0.0.1:9/shift/1"
        );
        assert_eq!(
            url_of(node("openai", "https://proxy.example/v1")),
            "https://proxy.example/v1"
        );
        assert_eq!(
            url_of(node("ollama", "http://localhost:11434")),
            "https://api.openai.com/v1"
        );
        assert_eq!(
            url_of(node("", "http://localhost:11434")),
            "https://api.openai.com/v1"
        );
    }

    /// A lower level naming an endpoint for another provider is skipped, not
    /// stopping the search: a field embedding with OpenAI under a collection
    /// naming an Ollama endpoint takes the node's OpenAI proxy, or OpenAI's
    /// default endpoint when the node names none.
    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.inference")]
    fn a_missing_url_skips_a_lower_level_serving_another_provider() {
        let field = VectorEmbeddingDescription::new("name_v", "text-embedding-3-small", "openai");
        let collection = VectorEmbeddingDefaults {
            provider: "ollama".into(),
            model: "nomic-embed-text".into(),
            url: "http://localhost:11434/api".into(),
        };
        let url_of =
            |node: VectorEmbeddingDefaults| field.clone().with_defaults(&collection, &node).url;
        let node = |provider: &str, url: &str| VectorEmbeddingDefaults {
            provider: provider.into(),
            model: String::new(),
            url: url.into(),
        };
        assert_eq!(
            url_of(node("openai", "https://proxy.example/v1")),
            "https://proxy.example/v1"
        );
        assert_eq!(
            url_of(node("", "https://proxy.example/v1")),
            "https://proxy.example/v1"
        );
        assert_eq!(
            url_of(VectorEmbeddingDefaults::default()),
            "https://api.openai.com/v1"
        );
    }

    #[test]
    fn max_tokens_is_written_only_when_explicit() {
        let derived = VectorEmbeddingDescription::new("vec", "text-embedding-3-small", "openai");
        let json = serde_json::to_value(&derived).unwrap();
        assert!(json.get("MaxTokens").is_none());

        let explicit = derived.with_max_tokens(100);
        let json = serde_json::to_value(&explicit).unwrap();
        assert_eq!(json["MaxTokens"], 100);
        let parsed: VectorEmbeddingDescription = serde_json::from_value(json).unwrap();
        assert_eq!(parsed.max_tokens, Some(100));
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
