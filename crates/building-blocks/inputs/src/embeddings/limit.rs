//! What a model's input limit is: the limits published for supported models,
//! the limit a provider reports in its model metadata, and the byte cut a
//! refused text gets.

use std::time::Duration;

use super::Client;
#[cfg(feature = "embedding-http")]
use super::{normalized_embedding_url, with_deadline};

/// The input limit published for a supported model.
///
/// An Ollama model is matched by its name before the tag, so
/// `nomic-embed-text:latest` takes `nomic-embed-text`'s limit.
pub fn known_embedding_input_tokens(provider: &str, model: &str) -> Option<u32> {
    let model = match provider {
        "ollama" => model.split_once(':').map_or(model, |(name, _)| name),
        _ => model,
    };
    match (provider, model) {
        (
            "openai",
            "text-embedding-3-small" | "text-embedding-3-large" | "text-embedding-ada-002",
        ) => Some(8191),
        ("ollama", "nomic-embed-text" | "bge-m3") => Some(8192),
        ("ollama", "all-minilm") => Some(256),
        ("ollama", "mxbai-embed-large") => Some(512),
        _ => None,
    }
}

/// `text` limited to at most `tokens` UTF-8 bytes, cut only between characters:
/// the cut a refused text gets before it is sent again.
///
/// Tokenizers with byte fallback cannot produce more tokens than there are
/// bytes, so a text cut this way fits a limit of `tokens` without guessing at
/// a provider-specific tokenizer.
pub fn truncate_embedding_input(text: &str, tokens: u32) -> &str {
    let limit = tokens as usize;
    if text.len() <= limit {
        return text;
    }
    let mut end = 0;
    for (at, ch) in text.char_indices() {
        let next = at + ch.len_utf8();
        if next > limit {
            break;
        }
        end = next;
    }
    &text[..end]
}

/// What a probe for a model's input limit learned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportedLimit {
    /// The provider reported this limit.
    Limit(u32),
    /// The provider answered, and reports no limit (a 4xx counts: it has no
    /// metadata endpoint, or not for this model).
    None,
    /// The provider could not be asked: a transport error, a 408, a 429, a
    /// 5xx, a body that is not JSON, or the probe's deadline. Worth asking
    /// again later.
    Unreachable,
}

/// The input limit a provider reports for `model`, when it reports one.
///
/// OpenAI-compatible servers may expose it as `max_input_tokens` (or a common
/// synonym) under the model object. Ollama reports it in `model_info` from
/// `/show`. A provider that does not report a limit, or is unavailable, leaves
/// the caller on the known-model limit or none.
pub async fn reported_embedding_input_limit(
    client: &Client,
    provider: &str,
    url: &str,
    model: &str,
    api_key: &str,
    timeout: Duration,
) -> ReportedLimit {
    #[cfg(not(feature = "embedding-http"))]
    {
        let _ = (client, provider, url, model, api_key, timeout);
        ReportedLimit::Unreachable
    }
    #[cfg(feature = "embedding-http")]
    {
        let base = normalized_embedding_url(url);
        let candidates = match provider {
            "openai" => vec![
                (format!("{base}/models/{model}"), None),
                (format!("{base}/models"), None),
            ],
            "ollama" => vec![(
                format!("{base}/show"),
                Some(serde_json::json!({ "model": model })),
            )],
            _ => return ReportedLimit::None,
        };
        let exchange = async {
            let mut unreachable = false;
            for (endpoint, body) in candidates {
                // Ollama serves `/show` only on POST.
                let mut request = match provider {
                    "ollama" => client.post(&endpoint),
                    _ => client.get(&endpoint),
                };
                if provider == "openai" && !api_key.is_empty() {
                    request = request.bearer_auth(api_key);
                }
                let response = match body {
                    Some(body) => request.json(&body).send().await,
                    None => request.send().await,
                };
                let response = match response {
                    Ok(response) => response,
                    Err(error) => {
                        tracing::debug!(%endpoint, %error, "embedding input limit probe failed");
                        unreachable = true;
                        continue;
                    }
                };
                let status = response.status();
                if !status.is_success() {
                    tracing::debug!(%endpoint, %status, "embedding input limit probe refused");
                    unreachable |= transient(status.as_u16());
                    continue;
                }
                let Ok(answer) = response.json::<serde_json::Value>().await else {
                    tracing::debug!(%endpoint, "embedding input limit probe answered no JSON");
                    unreachable = true;
                    continue;
                };
                if let Some(limit) = reported_limit_for_model(&answer, model) {
                    return ReportedLimit::Limit(limit);
                }
            }
            if unreachable {
                ReportedLimit::Unreachable
            } else {
                ReportedLimit::None
            }
        };
        with_deadline(timeout, exchange).await.unwrap_or_else(|_| {
            tracing::debug!(%url, "embedding input limit probe ran out of time");
            ReportedLimit::Unreachable
        })
    }
}

/// A status the embedding request itself would send again: a request
/// timeout, rate limiting or a server error.
#[cfg(any(feature = "embedding-http", test))]
fn transient(status: u16) -> bool {
    matches!(status, 408 | 429) || (500..600).contains(&status)
}

#[cfg(any(feature = "embedding-http", test))]
fn reported_limit_for_model(answer: &serde_json::Value, model: &str) -> Option<u32> {
    if let Some(entries) = answer.get("data").and_then(serde_json::Value::as_array) {
        return entries
            .iter()
            .find(|entry| {
                ["id", "model", "name"].iter().any(|key| {
                    entry
                        .get(*key)
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|name| name == model)
                })
            })
            .and_then(reported_limit);
    }
    reported_limit(answer)
}

#[cfg(any(feature = "embedding-http", test))]
fn reported_limit(answer: &serde_json::Value) -> Option<u32> {
    const NAMES: &[&str] = &[
        "max_input_tokens",
        "max_input_length",
        "max_model_len",
        "context_length",
        "context_window",
        "n_ctx",
    ];
    fn positive(value: &serde_json::Value) -> Option<u32> {
        value
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value > 0)
    }
    fn at_names(value: &serde_json::Value) -> Option<u32> {
        let object = value.as_object()?;
        NAMES
            .iter()
            .find_map(|name| object.get(*name).and_then(positive))
    }
    fn walk(value: &serde_json::Value) -> Option<u32> {
        if let Some(limit) = at_names(value) {
            return Some(limit);
        }
        match value {
            serde_json::Value::Array(values) => values.iter().find_map(walk),
            serde_json::Value::Object(object) => {
                if let Some(serde_json::Value::Object(model_info)) = object.get("model_info") {
                    if let Some(limit) = model_info
                        .iter()
                        .filter(|(name, _)| name.ends_with(".context_length"))
                        .filter_map(|(_, value)| positive(value))
                        .max()
                    {
                        return Some(limit);
                    }
                }
                object.values().find_map(walk)
            }
            _ => None,
        }
    }
    walk(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_models_have_their_published_limit_and_others_none() {
        assert_eq!(
            known_embedding_input_tokens("openai", "text-embedding-3-small"),
            Some(8191)
        );
        assert_eq!(
            known_embedding_input_tokens("ollama", "all-minilm"),
            Some(256)
        );
        assert_eq!(
            known_embedding_input_tokens("ollama", "nomic-embed-text:latest"),
            Some(8192)
        );
        assert_eq!(
            known_embedding_input_tokens("ollama", "bge-m3:567m"),
            Some(8192)
        );
        assert_eq!(known_embedding_input_tokens("", "unknown"), None);
    }

    #[test]
    fn truncation_keeps_whole_characters_within_the_byte_limit() {
        assert_eq!(truncate_embedding_input("abcdef", 4), "abcd");
        assert_eq!(truncate_embedding_input("aéclair", 3), "aé");
        assert_eq!(truncate_embedding_input("short", 20), "short");
    }

    #[test]
    fn a_timeout_a_rate_limit_and_a_server_error_are_transient() {
        assert!(transient(408));
        assert!(transient(429));
        assert!(transient(503));
        assert!(!transient(404));
        assert!(!transient(400));
    }

    #[test]
    fn provider_metadata_reads_common_limit_fields() {
        assert_eq!(
            reported_limit(&serde_json::json!({"max_input_tokens": 99})),
            Some(99)
        );
        assert_eq!(
            reported_limit(&serde_json::json!({
                "model_info": {"bert.context_length": 8192, "general.context_length": 4096}
            })),
            Some(8192)
        );
        assert_eq!(
            reported_limit(&serde_json::json!({"data": [{"max_model_len": 2048}]})),
            Some(2048)
        );
        assert_eq!(
            reported_limit_for_model(
                &serde_json::json!({
                    "data": [
                        {"id": "other", "max_input_tokens": 1024},
                        {"id": "wanted", "max_input_tokens": 2048}
                    ]
                }),
                "wanted"
            ),
            Some(2048)
        );
    }
}
