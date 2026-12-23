//! What a model's input limit is: the limit a provider reports in its model
//! metadata, and the byte cut a refused text gets.

use std::time::Duration;

use super::Client;
#[cfg(feature = "embedding-http")]
use super::{normalized_embedding_url, with_deadline};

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
/// Every provider is asked the same way, over the endpoints it serves model
/// metadata on: an OpenAI-compatible server exposes the limit as
/// `max_input_tokens` (or a common synonym) under the model object, which
/// Ollama feeds in `model_info` from `/show`. A provider that does not report
/// a limit, or is unavailable, leaves the caller on the limit the refusal
/// names or none.
///
/// Without the `embedding-http` feature there is no client to ask, so every
/// provider is unreachable.
#[cfg(not(feature = "embedding-http"))]
pub async fn reported_embedding_input_limit(
    _client: &Client,
    _provider: &str,
    _url: &str,
    _model: &str,
    _api_key: &str,
    _timeout: Duration,
) -> ReportedLimit {
    ReportedLimit::Unreachable
}

/// The input limit a provider reports for `model`, when it reports one.
#[cfg(feature = "embedding-http")]
pub async fn reported_embedding_input_limit(
    client: &Client,
    provider: &str,
    url: &str,
    model: &str,
    api_key: &str,
    timeout: Duration,
) -> ReportedLimit {
    let base = normalized_embedding_url(url);
    let candidates = probe_endpoints(provider, base, model);
    if candidates.is_empty() {
        return ReportedLimit::None;
    }
    let exchange = async {
        let mut unreachable = false;
        for probe in candidates {
            let (endpoint, mut request) = match probe {
                Probe::Get(endpoint) => {
                    let request = client.get(&endpoint);
                    (endpoint, request)
                }
                Probe::Post(endpoint, body) => {
                    let request = client.post(&endpoint).json(&body);
                    (endpoint, request)
                }
            };
            if !api_key.is_empty() {
                request = request.bearer_auth(api_key);
            }
            let response = match request.send().await {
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

/// One request the limit probe makes: how a provider's model metadata is
/// asked for a model's input limit.
#[cfg(feature = "embedding-http")]
enum Probe {
    Get(String),
    /// The endpoint, and the body of its `POST`.
    Post(String, serde_json::Value),
}

/// How `provider`'s model metadata is asked for a model's input limit. A
/// provider with no metadata endpoint has none.
#[cfg(feature = "embedding-http")]
fn probe_endpoints(provider: &str, base: &str, model: &str) -> Vec<Probe> {
    match provider {
        "openai" => vec![
            Probe::Get(format!("{base}/models/{model}")),
            Probe::Get(format!("{base}/models")),
        ],
        // Ollama serves `/show` only on POST.
        "ollama" => vec![Probe::Post(
            format!("{base}/show"),
            serde_json::json!({ "model": model }),
        )],
        _ => Vec::new(),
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
