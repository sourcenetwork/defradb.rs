use crate::error::{Error, Result as DbResult};
use crate::search::EmbeddingClientConfig;
use document::{Document, NormalValue};
use inputs::embeddings::{
    call_embedding_fitting, normalized_embedding_url, EmbeddingCallError, EMBEDDING_TIMEOUT,
};
use rapidhash::RapidHashSet;
use schema::VectorEmbeddingDescription;
use serde::{Deserialize, Serialize};
use tracing::warn;

/// Generate and set embedding vectors on a document based on the collection's
/// vector embedding configuration.
///
/// Returns the names of fields that were generated (so the caller can add them
/// to modified_fields for block creation).
///
/// On create: generates embeddings for all configured fields unless the user
/// already provided the vector value. Runs BEFORE doc ID generation so the
/// content-addressed ID includes embedding values.
///
/// On update: generates embeddings only if a source field was modified.
/// Skips generation if the user explicitly set the vector field.
///
/// The requests go through the process's embedding service, on its network
/// runtime, never from the calling task.
pub async fn set_embedding(
    embeddings: &[VectorEmbeddingDescription],
    doc: &mut Document,
    is_create: bool,
    modified_fields: Option<&RapidHashSet<String>>,
    embedding_config: &EmbeddingClientConfig,
) -> crate::Result<Vec<String>> {
    set_embedding_with(
        &crate::remote_inputs::shared_embeddings(),
        embeddings,
        doc,
        is_create,
        modified_fields,
        embedding_config,
    )
    .await
}

/// [`set_embedding`] through `service`: a database's own.
pub(crate) async fn set_embedding_with(
    service: &inputs::Service<crate::remote_inputs::Embeddings>,
    embeddings: &[VectorEmbeddingDescription],
    doc: &mut Document,
    is_create: bool,
    modified_fields: Option<&RapidHashSet<String>>,
    embedding_config: &EmbeddingClientConfig,
) -> crate::Result<Vec<String>> {
    let wanted = embedding_keys(
        embeddings,
        doc,
        is_create,
        modified_fields,
        embedding_config,
    );
    if wanted.is_empty() {
        return Ok(Vec::new());
    }

    // Every field's text goes out at once.
    let (fields, keys): (Vec<_>, Vec<_>) = wanted.into_iter().unzip();
    let vectors = service.get_many(keys).await;
    let mut generated = Vec::with_capacity(fields.len());
    for (field, vector) in fields.into_iter().zip(vectors) {
        let vector = vector.map_err(crate::remote_inputs::embedding_error)?;
        doc.set(&field, NormalValue::Float64Array(vector.to_vec()))
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
        generated.push(field);
    }
    Ok(generated)
}

/// The embeddings `doc` needs generated, each as its field and the key the
/// embedding service answers it by.
fn embedding_keys(
    embeddings: &[VectorEmbeddingDescription],
    doc: &Document,
    is_create: bool,
    modified_fields: Option<&RapidHashSet<String>>,
    embedding_config: &EmbeddingClientConfig,
) -> Vec<(String, crate::remote_inputs::Embedding)> {
    let mut wanted = Vec::new();
    for embedding in embeddings {
        // Skip if user explicitly provided the embedding vector
        if is_create {
            if let Some(fv) = doc.get_field_value(&embedding.field_name) {
                if fv.is_dirty() {
                    continue;
                }
            }
        } else if let Some(fields) = modified_fields {
            if fields.contains(&embedding.field_name) {
                continue;
            }
        }

        // On update, check if any source field was modified
        if !is_create {
            if let Some(fields) = modified_fields {
                let any_source_modified = embedding.fields.iter().any(|f| fields.contains(f));
                if !any_source_modified {
                    continue;
                }
            }
        }

        let resolved_config = match resolve_embedding_config_checked(embedding, embedding_config) {
            Ok(config) => config,
            // Missing runtime config is non-fatal by design: collection schemas may
            // declare embeddings while node-level defaults are intentionally absent.
            Err(MissingEmbeddingConfig::Url) => {
                warn!(
                    field = %embedding.field_name,
                    "embedding URL is empty, skipping embedding generation"
                );
                continue;
            }
            Err(MissingEmbeddingConfig::Model) => {
                warn!(
                    field = %embedding.field_name,
                    "embedding model is empty, skipping embedding generation"
                );
                continue;
            }
            Err(MissingEmbeddingConfig::Provider) => {
                warn!(
                    field = %embedding.field_name,
                    "embedding provider is empty, skipping embedding generation"
                );
                continue;
            }
        };

        let input = EmbeddingInput {
            provider: resolved_config.provider.to_string(),
            url: resolved_config.url.to_string(),
            model: resolved_config.model.to_string(),
            api_key: api_key_for_url(
                resolved_config.provider,
                embedding_config,
                resolved_config.url,
            ),
            max_tokens: embedding.max_tokens,
            text: source_text(embedding, doc),
            generation: doc.collection().embedding_generation.clone(),
        };
        wanted.push((
            embedding.field_name.clone(),
            crate::remote_inputs::Embedding::new(input),
        ));
    }
    wanted
}

/// Asks `service` at once for the embeddings every document of `docs` needs
/// on create, so their answers wait in its cache when each document is
/// prepared: one round trip per batch of texts, not one per document. A
/// failure is left for the document's own request to report.
pub(crate) async fn prefetch_embeddings(
    service: &inputs::Service<crate::remote_inputs::Embeddings>,
    embeddings: &[VectorEmbeddingDescription],
    docs: &[Document],
    embedding_config: &EmbeddingClientConfig,
) {
    let keys: Vec<_> = docs
        .iter()
        .flat_map(|doc| embedding_keys(embeddings, doc, true, None, embedding_config))
        .map(|(_, key)| key)
        .collect();
    if keys.len() > 1 {
        service.get_many(keys).await;
    }
}

/// The text an embedding embeds: each source field's value, one per line.
fn source_text(embedding: &VectorEmbeddingDescription, doc: &Document) -> String {
    let mut text = String::new();
    for field in &embedding.fields {
        if let Some(value) = doc.get(field) {
            text.push_str(&normal_value_to_string(value));
            text.push('\n');
        }
    }
    text
}

/// Apply only exact memoized embedding responses inside a transaction attempt.
pub(crate) fn set_embedding_from_inputs(
    embeddings: &[VectorEmbeddingDescription],
    doc: &mut Document,
    is_create: bool,
    modified_fields: &RapidHashSet<String>,
    config: &EmbeddingClientConfig,
    inputs: &query::prepared::PreparedInputMemo,
) -> query::error::Result<Vec<String>> {
    let mut generated = Vec::new();
    let mut first_miss = None;
    for embedding in embeddings {
        if is_create
            && doc
                .get_field_value(&embedding.field_name)
                .is_some_and(|field| field.is_dirty())
        {
            continue;
        }
        if !is_create && modified_fields.contains(&embedding.field_name)
            || !is_create
                && !embedding
                    .fields
                    .iter()
                    .any(|field| modified_fields.contains(field))
            || resolve_embedding_config_checked(embedding, config).is_err()
        {
            continue;
        }
        let request = prepared_embedding_request(embedding, doc, config)
            .map_err(query::error::QueryError::execution)?;
        // A miss is noted and the other fields go on: every embedding the
        // document lacks is asked for in one wave.
        let Some(response) = inputs.get_or_want(&request) else {
            first_miss.get_or_insert(request);
            continue;
        };
        let vector: Vec<f64> = serde_json::from_slice(&response).map_err(|error| {
            query::error::QueryError::execution(format!("invalid prepared embedding: {error}"))
        })?;
        doc.set(&embedding.field_name, NormalValue::Float64Array(vector))
            .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
        generated.push(embedding.field_name.clone());
    }
    match first_miss {
        Some(request) => Err(query::error::QueryError::NeedsInput(request)),
        None => Ok(generated),
    }
}

/// Exact provider request needed to resolve an embedding after an attempt
/// discovered newer source fields. The API key stays in this internal byte
/// request and is redacted by `PreparedInputRequest::Debug`.
#[derive(Serialize, Deserialize)]
struct PreparedEmbeddingRequest {
    provider: String,
    url: String,
    model: String,
    api_key: String,
    #[serde(default)]
    max_tokens: Option<u32>,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<String>,
}

pub(crate) fn prepared_embedding_request(
    embedding: &VectorEmbeddingDescription,
    doc: &Document,
    config: &EmbeddingClientConfig,
) -> Result<query::prepared::PreparedInputRequest, String> {
    let resolved =
        resolve_embedding_config_checked(embedding, config).map_err(|missing| match missing {
            MissingEmbeddingConfig::Url => "embedding URL is empty".to_string(),
            MissingEmbeddingConfig::Model => "embedding model is empty".to_string(),
            MissingEmbeddingConfig::Provider => "embedding provider is empty".to_string(),
        })?;
    let request = PreparedEmbeddingRequest {
        provider: resolved.provider.to_string(),
        url: resolved.url.to_string(),
        model: resolved.model.to_string(),
        api_key: api_key_for_url(resolved.provider, config, resolved.url),
        max_tokens: embedding.max_tokens,
        text: source_text(embedding, doc),
        generation: doc.collection().embedding_generation.clone(),
    };
    let bytes = serde_json::to_vec(&request).map_err(|error| error.to_string())?;
    Ok(query::prepared::PreparedInputRequest::new(
        query::prepared::PreparedInputKind::Embedding,
        bytes,
    ))
}

/// The node credential is sent only to its configured endpoint, or to the
/// selected provider's default when the node configured no URL. A different
/// URL introduced by a collection or field is not trusted with it.
fn api_key_for_url(provider: &str, config: &EmbeddingClientConfig, resolved_url: &str) -> String {
    let configured = config.url.trim();
    let trusted_url = if configured.is_empty() {
        schema::default_url(provider).unwrap_or_default()
    } else {
        configured
    };
    let trusted_url = normalized_embedding_url(trusted_url);
    if !trusted_url.is_empty() && normalized_embedding_url(resolved_url) == trusted_url {
        config.api_key.clone()
    } else {
        String::new()
    }
}

/// One prepared embedding request, straight to the provider: the path the
/// prepared-input test drives. A database resolves through its embedding
/// service instead.
#[cfg(test)]
pub(crate) async fn resolve_prepared_embedding_request(request: &[u8]) -> Result<Vec<u8>, String> {
    let request = EmbeddingInput::decode(request)?;
    let client = inputs::embeddings::client(&edge::testing::edge());
    let text = match request.max_tokens {
        Some(chars) => inputs::embeddings::cut_to_chars(&request.text, chars),
        None => &request.text,
    };
    let limit = request.max_tokens;
    let embedding = call_embedding_fitting(
        &client,
        &request.provider,
        &request.url,
        &request.model,
        &request.api_key,
        text,
        EMBEDDING_TIMEOUT,
        &limit,
    )
    .await
    .map_err(|error| error.to_string())?;
    serde_json::to_vec(&embedding).map_err(|error| error.to_string())
}

/// One embedding to make, as a prepared request carries it.
#[derive(Clone, Debug)]
pub(crate) struct EmbeddingInput {
    pub provider: String,
    pub url: String,
    pub model: String,
    pub api_key: String,
    pub max_tokens: Option<u32>,
    pub text: String,
    pub generation: Option<String>,
}

impl EmbeddingInput {
    /// The input a prepared embedding request names.
    pub(crate) fn decode(request: &[u8]) -> Result<Self, String> {
        let request: PreparedEmbeddingRequest =
            serde_json::from_slice(request).map_err(|error| error.to_string())?;
        Ok(Self {
            provider: request.provider,
            url: request.url,
            model: request.model,
            api_key: request.api_key,
            max_tokens: request.max_tokens,
            text: request.text,
            generation: request.generation,
        })
    }
}

/// Embed free-form text with the node's embedding provider, as a query
/// naming no provider does.
pub async fn embed_text(
    embedding_config: &EmbeddingClientConfig,
    text: &str,
    model: Option<&str>,
) -> DbResult<Vec<f64>> {
    embed_text_with_provider(embedding_config, "", text, model).await
}

/// Embed query text in `provider`'s request form, as document embeddings are
/// sent. A refused text is cut to the limit the refusal names only: this
/// helper does not ask the provider's model metadata, which the embedding
/// service does for documents and for a search's query text.
pub async fn embed_text_with_provider(
    embedding_config: &EmbeddingClientConfig,
    provider: &str,
    text: &str,
    model: Option<&str>,
) -> DbResult<Vec<f64>> {
    let input = query_input(embedding_config, provider, text, model, None).map_err(Error::other)?;
    let client = inputs::embeddings::shared_client()?;
    let limit: Option<u32> = None;
    call_embedding_fitting(
        &client,
        &input.provider,
        &input.url,
        &input.model,
        &input.api_key,
        &input.text,
        embedding_config.timeout.unwrap_or(EMBEDDING_TIMEOUT),
        &limit,
    )
    .await
    .map_err(Error::from)
}

/// A query text's embedding, through the process's embedding service on
/// its network runtime: never cached, so each query asks its provider.
pub(crate) async fn embed_query(input: EmbeddingInput) -> Result<Vec<f64>, EmbeddingCallError> {
    crate::remote_inputs::shared_embeddings()
        .get(crate::remote_inputs::Embedding::query(input))
        .await
        .map(|vector| vector.to_vec())
        .map_err(crate::remote_inputs::embedding_error)
}

/// What a query over the vector field `field` embeds its text with: the
/// settings the field's documents were embedded with
/// ([`resolve_embedding_config_checked`]), so the query vector and the stored
/// ones come from one provider and model. A query naming another provider or
/// model is refused, since its vector could not be compared with the field's.
/// A query may send to another endpoint, which then gets no API key; the
/// field's `maxTokens` cuts the text unless the query names a limit.
pub(crate) fn field_query_input(
    field: &VectorEmbeddingDescription,
    embedding_config: &EmbeddingClientConfig,
    named: QuerySettings<'_>,
    text: &str,
) -> Result<EmbeddingInput, String> {
    let resolved =
        resolve_embedding_config_checked(field, embedding_config).map_err(|missing| {
            format!(
            "{missing}: vector field {} has no complete embedding settings to embed the query with",
            field.field_name
        )
        })?;
    let differs = |kind: &str, named: Option<&str>, field_value: &str| {
        named
            .map(str::trim)
            .filter(|named| !named.is_empty() && *named != field_value)
            .map(|named| {
                format!(
                    "the query names embedding {kind} {named}, but vector field {} is embedded \
                     with {field_value}: vectors from another {kind} cannot be compared",
                    field.field_name
                )
            })
    };
    if let Some(refusal) = differs("provider", named.provider, resolved.provider)
        .or_else(|| differs("model", named.model, resolved.model))
    {
        return Err(refusal);
    }
    let url = named
        .url
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .unwrap_or(resolved.url);
    // A query override cannot widen the node's endpoint policy. The
    // same normalized form the request itself uses, so an override differing
    // only by whitespace or a trailing slash keeps it.
    let api_key = if inputs::embeddings::normalized_embedding_url(url)
        == inputs::embeddings::normalized_embedding_url(resolved.url)
    {
        api_key_for_url(resolved.provider, embedding_config, url)
    } else {
        String::new()
    };
    Ok(EmbeddingInput {
        provider: resolved.provider.to_string(),
        url: url.to_string(),
        model: resolved.model.to_string(),
        api_key,
        max_tokens: named
            .max_tokens
            .or(field.max_tokens)
            .filter(|tokens| *tokens > 0),
        text: text.to_string(),
        generation: None,
    })
}

/// The provider, model, endpoint and input limit a query names, each unset
/// when it names none.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct QuerySettings<'a> {
    pub provider: Option<&'a str>,
    pub model: Option<&'a str>,
    pub url: Option<&'a str>,
    pub max_tokens: Option<u32>,
}

/// What a query's text embeds with when it searches no vector field: the
/// endpoint the config names and the model the query names, else the
/// config's.
pub(crate) fn query_input(
    embedding_config: &EmbeddingClientConfig,
    provider: &str,
    text: &str,
    model: Option<&str>,
    max_tokens: Option<u32>,
) -> Result<EmbeddingInput, &'static str> {
    let model = model
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .or_else(|| {
            let default_model = embedding_config.model.trim();
            (!default_model.is_empty()).then_some(default_model)
        });
    // The same fallbacks a write takes: a provider named by the model or the
    // endpoint, and a known provider's endpoint when none is configured.
    let configured = embedding_config.url.trim();
    let provider = match (provider.trim(), embedding_config.provider.trim()) {
        // An endpoint nothing identifies takes the OpenAI-compatible form a
        // query has always used.
        ("", "") => schema::infer_provider(model.unwrap_or_default(), configured).unwrap_or(
            match configured {
                "" => "",
                _ => "openai",
            },
        ),
        ("", node) => node,
        (named, _) => named,
    };
    // A missing URL is reported before a missing model, as it always was.
    let url = match configured {
        "" => schema::default_url(provider).ok_or("embedding URL is empty")?,
        url => url,
    };
    let model = model.ok_or("embedding model is empty")?;
    Ok(EmbeddingInput {
        provider: provider.to_string(),
        url: url.to_string(),
        model: model.to_string(),
        api_key: embedding_config.api_key.clone(),
        max_tokens: max_tokens.filter(|tokens| *tokens > 0),
        text: text.to_string(),
        generation: None,
    })
}

fn normal_value_to_string(val: &NormalValue) -> String {
    match val {
        NormalValue::String(s) => s.clone(),
        NormalValue::Int(i) => i.to_string(),
        NormalValue::Float64(f) => format!("{}", f),
        NormalValue::Float32(f) => format!("{}", f),
        NormalValue::Bool(b) => b.to_string(),
        other => format!("{:?}", other),
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum MissingEmbeddingConfig {
    #[error("embedding URL is empty")]
    Url,
    #[error("embedding model is empty")]
    Model,
    #[error("embedding provider is empty")]
    Provider,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ResolvedEmbeddingConfig<'a> {
    pub provider: &'a str,
    pub url: &'a str,
    pub model: &'a str,
}

pub fn resolve_embedding_config<'a>(
    embedding: &'a VectorEmbeddingDescription,
    embedding_config: &'a EmbeddingClientConfig,
) -> crate::Result<ResolvedEmbeddingConfig<'a>> {
    resolve_embedding_config_checked(embedding, embedding_config).map_err(crate::Error::from)
}

/// What `embedding` asks its provider with: the bundle of the nearest layer
/// naming a setting (the field, the collection's defaults in
/// `embedding_config.collection`, then the node's), as
/// `VectorEmbeddingDescription::with_defaults` resolves it. A missing setting
/// is reported in the order this check always used: the URL, then the
/// model, then the provider.
pub(crate) fn resolve_embedding_config_checked<'a>(
    embedding: &'a VectorEmbeddingDescription,
    embedding_config: &'a EmbeddingClientConfig,
) -> Result<ResolvedEmbeddingConfig<'a>, MissingEmbeddingConfig> {
    let resolved = schema::resolve_settings(
        embedding.settings(),
        embedding_config.collection.settings(),
        embedding_config.node_settings(),
    );
    if resolved.url.is_empty() {
        return Err(MissingEmbeddingConfig::Url);
    }
    if resolved.model.is_empty() {
        return Err(MissingEmbeddingConfig::Model);
    }
    // A bundle that names no supported provider cannot be embedded: the
    // request would reach no endpoint in a known form.
    if resolved.provider.is_empty() {
        return Err(MissingEmbeddingConfig::Provider);
    }
    Ok(ResolvedEmbeddingConfig {
        provider: resolved.provider,
        url: resolved.url,
        model: resolved.model,
    })
}

impl From<EmbeddingCallError> for Error {
    fn from(error: EmbeddingCallError) -> Self {
        Error::Embedding(error)
    }
}

#[cfg(test)]
#[path = "../../tests/common/http.rs"]
mod test_http;

#[cfg(test)]
mod query_input_tests {
    use super::*;

    fn config(provider: &str, model: &str, url: &str) -> EmbeddingClientConfig {
        EmbeddingClientConfig {
            provider: provider.into(),
            url: url.into(),
            model: model.into(),
            ..Default::default()
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.query")]
    fn a_query_without_a_url_takes_the_providers_endpoint() {
        let node = config("ollama", "nomic-embed-text", "");
        let input = query_input(&node, &node.provider, "rivers", None, None).unwrap();
        assert_eq!(input.url, "http://localhost:11434/api");
        assert_eq!(input.provider, "ollama");
    }

    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.query")]
    fn a_query_without_a_provider_or_url_infers_both_from_the_model() {
        let node = config("", "text-embedding-3-small", "");
        let input = query_input(&node, "", "rivers", None, None).unwrap();
        assert_eq!(input.provider, "openai");
        assert_eq!(input.url, "https://api.openai.com/v1");
    }

    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.query")]
    fn a_query_without_a_provider_takes_the_nodes() {
        let node = config("ollama", "my-model", "");
        let input = query_input(&node, "", "rivers", None, None).unwrap();
        assert_eq!(input.provider, "ollama");
        assert_eq!(input.url, "http://localhost:11434/api");
    }

    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.query")]
    fn a_query_naming_nothing_known_still_needs_a_url() {
        let node = config("", "my-model", "");
        assert_eq!(
            query_input(&node, "", "rivers", None, None).err(),
            Some("embedding URL is empty")
        );
    }

    /// With neither a URL nor a model, the URL is reported, as before
    /// shared defaults.
    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.query")]
    fn a_query_with_no_url_or_model_reports_the_url() {
        let node = config("", "", "");
        assert_eq!(
            query_input(&node, "", "rivers", None, None).err(),
            Some("embedding URL is empty")
        );
    }

    /// A query over a vector field takes the bundle the field resolves to,
    /// not the node's provider: the collection's OpenAI model on an Ollama
    /// node queries OpenAI at its default endpoint.
    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.query")]
    fn a_field_query_takes_the_collections_bundle_over_the_nodes_provider() {
        let field =
            VectorEmbeddingDescription::new("title_v", "", "").with_fields(vec!["title".into()]);
        let config = config("ollama", "nomic-embed-text", "http://localhost:11434")
            .with_collection_defaults(&schema::VectorEmbeddingDefaults {
                model: "text-embedding-3-small".into(),
                ..Default::default()
            });
        let input = field_query_input(&field, &config, QuerySettings::default(), "rivers").unwrap();
        assert_eq!(input.provider, "openai");
        assert_eq!(input.model, "text-embedding-3-small");
        assert_eq!(input.url, "https://api.openai.com/v1");
    }

    /// A field's missing URL skips a collection endpoint for another provider
    /// and takes the node's endpoint for its own: the query goes to the node's
    /// proxy, not to the collection's Ollama endpoint or OpenAI's public one.
    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.query")]
    fn a_field_query_skips_a_collection_endpoint_for_another_provider() {
        let field = VectorEmbeddingDescription::new("title_v", "my-model", "ollama")
            .with_fields(vec!["title".into()]);
        let config = config("ollama", "", "http://proxy.example:17").with_collection_defaults(
            &schema::VectorEmbeddingDefaults {
                provider: "openai".into(),
                model: "text-embedding-3-small".into(),
                url: "https://collection.example/v1".into(),
            },
        );
        let input = field_query_input(&field, &config, QuerySettings::default(), "rivers").unwrap();
        assert_eq!(input.provider, "ollama");
        assert_eq!(input.url, "http://proxy.example:17");
    }

    /// A field with nothing to embed with reports the missing setting, in
    /// the order a write does.
    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.query")]
    fn a_field_query_with_no_settings_reports_the_url() {
        let field = VectorEmbeddingDescription::new("title_v", "", "");
        let error = field_query_input(
            &field,
            &config("", "", ""),
            QuerySettings::default(),
            "rivers",
        )
        .err()
        .unwrap();
        assert!(error.starts_with("embedding URL is empty"), "{error}");
    }
}

#[cfg(test)]
mod prepared_input_tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::test_http::HttpServer;

    /// The request goes out on the network runtime, as it does from a node.
    async fn on_edge(request: &[u8]) -> Vec<u8> {
        let request = request.to_vec();
        edge::testing::edge()
            .spawn(async move { resolve_prepared_embedding_request(&request).await })
            .await
            .unwrap()
            .unwrap()
    }

    #[test]
    fn retries_reuse_exact_embedding_response_and_changed_source_fetches_again() {
        workers::block_on(async {
            let provider_calls = std::sync::Arc::new(AtomicUsize::new(0));
            let call_count = std::sync::Arc::clone(&provider_calls);
            let server = HttpServer::start(&["/embeddings"], move |_| {
                call_count.fetch_add(1, Ordering::SeqCst);
                json!({"data": [{"embedding": [1.0, 2.0]}]})
            });

            let description = VectorEmbeddingDescription {
                field_name: "vector".to_string(),
                fields: vec!["text".to_string()],
                model: "test-model".to_string(),
                provider: "openai".to_string(),
                template: String::new(),
                url: String::new(),
                max_tokens: None,
            };
            let config = EmbeddingClientConfig::new()
                .with_url(server.url())
                .with_model("test-model");
            let memo = query::prepared::PreparedInputMemo::default();
            let mut doc = Document::new(crate::common::schema::open_collection(&["text"]));
            doc.set("text", "source A").unwrap();
            let first = prepared_embedding_request(&description, &doc, &config).unwrap();

            for _ in 0..2 {
                if memo.get(&first).is_none() {
                    let bytes = on_edge(first.exact_request()).await;
                    memo.insert(first.clone(), bytes);
                }
            }
            assert_eq!(provider_calls.load(Ordering::SeqCst), 1);

            doc.set("text", "source B").unwrap();
            let changed = prepared_embedding_request(&description, &doc, &config).unwrap();
            assert!(memo.get(&changed).is_none());
            let bytes = on_edge(changed.exact_request()).await;
            memo.insert(changed, bytes);
            assert_eq!(provider_calls.load(Ordering::SeqCst), 2);
        })
        .unwrap()
    }

    #[test]
    #[mantra_macros::req_test("defra.embedding.defaults.query")]
    fn writes_and_queries_send_the_node_key_only_to_the_nodes_endpoint() {
        let mut doc = Document::new(crate::common::schema::open_collection(&["text"]));
        doc.set("text", "source").unwrap();
        let config = EmbeddingClientConfig::new()
            .with_url("https://node.example/v1")
            .with_model("test-model")
            .with_api_key("node-secret");
        let mut embedding = VectorEmbeddingDescription {
            field_name: "vector".to_string(),
            fields: vec!["text".to_string()],
            model: "test-model".to_string(),
            provider: "openai".to_string(),
            template: String::new(),
            url: " https://schema.example/v1/ ".to_string(),
            max_tokens: None,
        };

        let query =
            field_query_input(&embedding, &config, QuerySettings::default(), "source").unwrap();
        assert!(query.api_key.is_empty());
        let request = prepared_embedding_request(&embedding, &doc, &config).unwrap();
        assert!(EmbeddingInput::decode(request.exact_request())
            .unwrap()
            .api_key
            .is_empty());

        embedding.url = "https://node.example/v1/".to_string();
        let query =
            field_query_input(&embedding, &config, QuerySettings::default(), "source").unwrap();
        assert_eq!(query.api_key, "node-secret");
        let request = prepared_embedding_request(&embedding, &doc, &config).unwrap();
        assert_eq!(
            EmbeddingInput::decode(request.exact_request())
                .unwrap()
                .api_key,
            "node-secret"
        );
        let config = EmbeddingClientConfig::new().with_api_key("node-secret");
        for url in ["", " ", "/", " / "] {
            assert!(api_key_for_url("unknown", &config, url).is_empty());
        }
    }
}
