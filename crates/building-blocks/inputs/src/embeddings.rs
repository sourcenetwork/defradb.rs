//! Embedding requests to a provider: the body each provider's API is sent,
//! a deadline on every request, which failures may be sent again, and the
//! vectors read from the answer.

use std::time::Duration;

// HTTP: nuclei sockets natively, the browser's fetch on wasm32. Both have
// the same names.
#[cfg(all(target_arch = "wasm32", feature = "embedding-http"))]
use n0_future::time::timeout as with_deadline;
#[cfg(all(not(target_arch = "wasm32"), feature = "embedding-http"))]
use net::http as http_client;
#[cfg(all(not(target_arch = "wasm32"), feature = "embedding-http"))]
use net::Error as HttpError;
#[cfg(all(not(target_arch = "wasm32"), feature = "embedding-http"))]
use nuclei::time::timeout as with_deadline;
#[cfg(all(target_arch = "wasm32", feature = "embedding-http"))]
use reqwest as http_client;
#[cfg(all(target_arch = "wasm32", feature = "embedding-http"))]
use reqwest::Error as HttpError;

#[cfg(not(feature = "embedding-http"))]
/// A stand-in for callers when the provider HTTP client is omitted. Every
/// embedding request through it is refused.
#[derive(Clone, Debug, Default)]
pub struct Client;

/// How long one embedding request may take unless the config sets another.
pub const EMBEDDING_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a probe for a model's input limit may take, all its requests
/// together: short, since the embedding request waits behind it.
pub const EMBEDDING_LIMIT_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

mod fit;
mod limit;

pub use fit::{
    call_embedding_fitting, call_embeddings_fitting, cut_to_chars, limit_in_refusal, RefusalLimit,
    MAX_TRUNCATED_RETRIES,
};
pub use limit::{reported_embedding_input_limit, truncate_embedding_input, ReportedLimit};

/// Ollama's `prompt` form embeds one text per request: this many at once.
const SINGLE_TEXT_CONCURRENCY: usize = 16;

/// Why an embedding request failed, and whether sending it again may
/// succeed: a timeout, a transport error, 429 or 5xx.
#[derive(Clone, Debug, thiserror::Error)]
#[error("{message}")]
pub struct EmbeddingCallError {
    /// What went wrong.
    pub message: String,
    /// Whether sending the request again may succeed.
    pub retryable: bool,
    /// What kind of failure it was.
    pub kind: EmbeddingFailure,
    /// Whether the provider refused the input as longer than the model takes.
    pub too_long: bool,
}

impl EmbeddingCallError {
    /// A failure that sending the request again cannot fix.
    pub fn final_error(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            kind: EmbeddingFailure::NotAsked,
            too_long: false,
        }
    }

    fn no_vector(message: impl Into<String>) -> Self {
        Self {
            kind: EmbeddingFailure::NoVector,
            ..Self::final_error(message)
        }
    }
}

/// What kind of failure an embedding request met. Its text holds nothing the
/// provider wrote, which may repeat the request's text or its API key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EmbeddingFailure {
    #[error("embedding provider returned {}", status_line(*.0))]
    Status(u16),
    #[error("embedding provider gave no answer in time")]
    Timeout,
    #[error("embedding provider could not be reached")]
    Unreachable,
    #[error("embedding provider's answer could not be read")]
    Unreadable,
    #[error("embedding provider's answer holds no usable vector")]
    NoVector,
    #[error("embedding provider could not be asked")]
    NotAsked,
}

impl EmbeddingFailure {
    /// Whether the provider answered and turned down the text, rather than
    /// being down or asked the wrong way.
    pub fn refuses_text(self) -> bool {
        match self {
            Self::NoVector => true,
            Self::Status(status) => {
                (400..500).contains(&status)
                    && !matches!(status, 401..=405 | 407 | 408 | 421 | 425 | 426 | 429)
            }
            Self::Timeout | Self::Unreachable | Self::Unreadable | Self::NotAsked => false,
        }
    }
}

#[cfg(feature = "embedding-http")]
fn status_line(status: u16) -> String {
    http_client::StatusCode::from_u16(status)
        .map_or_else(|_| status.to_string(), |status| status.to_string())
}

/// The status names come from the HTTP client this build omits.
#[cfg(not(feature = "embedding-http"))]
fn status_line(status: u16) -> String {
    status.to_string()
}

/// The HTTP client embedding requests go out on.
#[cfg(feature = "embedding-http")]
pub use http_client::Client;

/// A client for embedding requests whose connections run on `edge`.
pub fn client(edge: &edge::Edge) -> Client {
    #[cfg(all(not(target_arch = "wasm32"), feature = "embedding-http"))]
    return Client::new(edge.clone());
    #[cfg(all(target_arch = "wasm32", feature = "embedding-http"))]
    {
        let _ = edge;
        Client::new()
    }
    #[cfg(not(feature = "embedding-http"))]
    {
        let _ = edge;
        Client
    }
}

/// The client on the process's on-demand network runtime (the browser's
/// fetch on wasm32), for embeddings asked with no edge; why there is none
/// when that runtime did not start.
pub fn shared_client() -> crate::Result<Client> {
    static CLIENT: regolith::sync::OnceCell<Client> = regolith::sync::OnceCell::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    #[cfg(all(not(target_arch = "wasm32"), feature = "embedding-http"))]
    let shared = client(edge::on_demand().map_err(|error| EmbeddingCallError {
        message: error.to_string(),
        retryable: true,
        kind: EmbeddingFailure::Unreachable,
        too_long: false,
    })?);
    #[cfg(all(target_arch = "wasm32", feature = "embedding-http"))]
    let shared = Client::new();
    #[cfg(not(feature = "embedding-http"))]
    let shared = Client;
    Ok(CLIENT.get_or_init_racy(|| shared).clone())
}

/// The form every embedding URL is used in: surrounding whitespace gone and
/// trailing slashes dropped, so `https://host/api/` and `https://host/api`
/// are one endpoint everywhere a URL is compared or joined.
pub fn normalized_embedding_url(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}

/// Embeds one text at one endpoint.
pub async fn call_embedding(
    client: &Client,
    provider: &str,
    url: &str,
    model: &str,
    api_key: &str,
    text: &str,
    timeout: Duration,
) -> crate::Result<Vec<f64>> {
    call_embeddings(client, provider, url, model, api_key, &[text], timeout)
        .await?
        .pop()
        .unwrap_or_else(|| {
            Err(
                EmbeddingCallError::no_vector("embedding response missing /data/0/embedding")
                    .into(),
            )
        })
}

/// Embeds `texts` at one endpoint, one answer per text in order: one
/// request carrying every text where the API takes an array
/// (OpenAI-compatible: a single text goes as a string, several as an
/// array), one request per text, `SINGLE_TEXT_CONCURRENCY` at a time,
/// where it does not (Ollama's `prompt` form). The error outside the
/// answers fails every text: the request did not get through.
pub async fn call_embeddings(
    client: &Client,
    provider: &str,
    url: &str,
    model: &str,
    api_key: &str,
    texts: &[&str],
    timeout: Duration,
) -> crate::Result<Vec<crate::Result<Vec<f64>>>> {
    #[cfg(not(feature = "embedding-http"))]
    {
        let _ = (client, provider, url, model, api_key, texts, timeout);
        Err(EmbeddingCallError::final_error(
            "remote embedding requests are not available in this build",
        )
        .into())
    }

    #[cfg(feature = "embedding-http")]
    {
        let endpoint = format!("{}/embeddings", normalized_embedding_url(url));
        match provider {
            "openai" => {
                let input = match texts {
                    [text] => serde_json::json!(text),
                    texts => serde_json::json!(texts),
                };
                let bearer = (!api_key.is_empty()).then_some(api_key);
                let body = serde_json::json!({ "model": model, "input": input });
                let result =
                    post_embedding_request(client, &endpoint, &body, bearer, timeout).await?;
                Ok(openai_vectors(&result, texts.len()))
            }
            "ollama" => {
                let mut vectors = Vec::with_capacity(texts.len());
                for chunk in texts.chunks(SINGLE_TEXT_CONCURRENCY) {
                    vectors.extend(
                        futures::future::join_all(
                            chunk.iter().map(|text| {
                                ollama_embedding(client, &endpoint, model, text, timeout)
                            }),
                        )
                        .await
                        .into_iter()
                        .map(|answer| answer.map_err(crate::Error::from)),
                    );
                }
                Ok(vectors)
            }
            _ => Err(EmbeddingCallError::final_error(format!(
                "unsupported embedding provider: {provider}"
            ))
            .into()),
        }
    }
}

/// One text by Ollama's `prompt` form, normalized to unit length.
#[cfg(feature = "embedding-http")]
async fn ollama_embedding(
    client: &Client,
    endpoint: &str,
    model: &str,
    text: &str,
    timeout: Duration,
) -> Result<Vec<f64>, EmbeddingCallError> {
    let body = serde_json::json!({ "model": model, "prompt": text });
    let result = post_embedding_request(client, endpoint, &body, None, timeout).await?;
    let mut vector = vector_at(&result, "/embedding")?;
    normalize_embedding(&mut vector)?;
    Ok(vector)
}

/// One embedding request, bounded by `timeout`: the JSON answer,
/// or why there is none.
#[cfg(feature = "embedding-http")]
async fn post_embedding_request(
    client: &Client,
    endpoint: &str,
    body: &serde_json::Value,
    bearer: Option<&str>,
    timeout: Duration,
) -> Result<serde_json::Value, EmbeddingCallError> {
    let mut request = client.post(endpoint);
    if let Some(api_key) = bearer {
        request = request.bearer_auth(api_key);
    }
    let transport = |error: HttpError| EmbeddingCallError {
        message: error.to_string(),
        retryable: true,
        kind: EmbeddingFailure::Unreachable,
        too_long: false,
    };
    let exchange = async {
        let resp = request.json(body).send().await.map_err(transport)?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            let too_long = fit::is_too_long(status.as_u16(), &text);
            return Err(EmbeddingCallError {
                message: format!("embedding provider returned {}: {}", status, text),
                retryable: !too_long && (status.as_u16() == 429 || status.is_server_error()),
                kind: EmbeddingFailure::Status(status.as_u16()),
                too_long,
            });
        }
        resp.json::<serde_json::Value>()
            .await
            .map_err(|error| EmbeddingCallError {
                kind: EmbeddingFailure::Unreadable,
                ..transport(error)
            })
    };
    with_deadline(timeout, exchange)
        .await
        .map_err(|_| EmbeddingCallError {
            message: format!("embedding provider gave no answer within {timeout:?}"),
            retryable: true,
            kind: EmbeddingFailure::Timeout,
            too_long: false,
        })?
}

/// The vectors of an OpenAI-compatible answer for `count` inputs, placed by
/// each entry's `index` (by position where an entry has none).
#[cfg(any(feature = "embedding-http", test))]
fn openai_vectors(result: &serde_json::Value, count: usize) -> Vec<crate::Result<Vec<f64>>> {
    let mut vectors: Vec<Option<Result<Vec<f64>, EmbeddingCallError>>> =
        (0..count).map(|_| None).collect();
    let entries = result
        .get("data")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for (position, entry) in entries.iter().enumerate() {
        let index = entry
            .get("index")
            .and_then(serde_json::Value::as_u64)
            .and_then(|index| usize::try_from(index).ok())
            .unwrap_or(position);
        if let Some(slot) = vectors.get_mut(index) {
            *slot = Some(vector_at(entry, "/embedding"));
        }
    }
    vectors
        .into_iter()
        .enumerate()
        .map(|(index, vector)| {
            vector
                .unwrap_or_else(|| {
                    Err(EmbeddingCallError::no_vector(format!(
                        "embedding response missing /data/{index}/embedding"
                    )))
                })
                .map_err(crate::Error::from)
        })
        .collect()
}

/// The numeric array at `pointer` in an answer.
#[cfg(any(feature = "embedding-http", test))]
fn vector_at(answer: &serde_json::Value, pointer: &str) -> Result<Vec<f64>, EmbeddingCallError> {
    let values = answer
        .pointer(pointer)
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            EmbeddingCallError::no_vector(format!("embedding response missing {pointer}"))
        })?;
    parse_embedding_vector_inner(values).map_err(EmbeddingCallError::no_vector)
}

#[cfg(feature = "embedding-http")]
fn normalize_embedding(embedding: &mut [f64]) -> Result<(), EmbeddingCallError> {
    let magnitude = embedding
        .iter()
        .map(|value| value * value)
        .sum::<f64>()
        .sqrt();
    if magnitude == 0.0 {
        return Err(EmbeddingCallError::no_vector(
            "embedding response contains a zero vector",
        ));
    }
    if (magnitude - 1.0).abs() >= 1e-6 {
        for value in embedding {
            *value /= magnitude;
        }
    }
    Ok(())
}

/// The numbers of an answer's embedding array, or which entry is not one.
pub fn parse_embedding_vector(embedding: &[serde_json::Value]) -> crate::Result<Vec<f64>> {
    parse_embedding_vector_inner(embedding)
        .map_err(|message| EmbeddingCallError::final_error(message).into())
}

fn parse_embedding_vector_inner(embedding: &[serde_json::Value]) -> Result<Vec<f64>, String> {
    embedding
        .iter()
        .enumerate()
        .map(|(index, value)| {
            value
                .as_f64()
                .ok_or_else(|| format!("embedding value at index {} is not numeric", index))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(not(target_arch = "wasm32"), feature = "embedding-http"))]
    #[test]
    fn unsupported_provider_keeps_its_owned_cause_and_retry_classification() {
        let client = client(edge::on_demand().expect("embedding test edge"));
        let single = futures_lite::future::block_on(call_embedding(
            &client,
            "unsupported",
            "",
            "",
            "",
            "text",
            EMBEDDING_TIMEOUT,
        ));
        let batch = futures_lite::future::block_on(call_embeddings(
            &client,
            "unsupported",
            "",
            "",
            "",
            &["one", "two"],
            EMBEDDING_TIMEOUT,
        ));
        for error in [single.unwrap_err(), batch.unwrap_err()] {
            let crate::Error::Source(cause) = error else {
                panic!("embedding refusal lost its typed cause: {error:?}");
            };
            assert!(!cause.retryable);
            assert_eq!(cause.message, "unsupported embedding provider: unsupported");
        }
    }

    #[test]
    fn only_an_answer_about_the_text_refuses_it() {
        let refuses = [
            EmbeddingFailure::NoVector,
            EmbeddingFailure::Status(400),
            EmbeddingFailure::Status(413),
            EmbeddingFailure::Status(422),
            EmbeddingFailure::Status(499),
        ];
        assert!(refuses.into_iter().all(EmbeddingFailure::refuses_text));
        let down = [
            200, 302, 401, 402, 403, 404, 405, 407, 408, 421, 425, 426, 429, 500, 503,
        ];
        for status in down {
            assert!(!EmbeddingFailure::Status(status).refuses_text(), "{status}");
        }
        for kind in [
            EmbeddingFailure::Timeout,
            EmbeddingFailure::Unreachable,
            EmbeddingFailure::Unreadable,
            EmbeddingFailure::NotAsked,
        ] {
            assert!(!kind.refuses_text(), "{kind}");
        }
    }

    #[cfg(feature = "embedding-http")]
    #[test]
    fn a_failure_names_its_status_and_nothing_else() {
        assert_eq!(
            EmbeddingFailure::Status(400).to_string(),
            "embedding provider returned 400 Bad Request"
        );
        assert_eq!(
            EmbeddingFailure::Status(599).to_string(),
            "embedding provider returned 599 <unknown status code>"
        );
    }

    #[test]
    fn vectors_are_placed_by_their_index_and_a_missing_one_is_an_error() {
        let answer = serde_json::json!({"data": [
            {"index": 1, "embedding": [2.0]},
            {"index": 0, "embedding": [1.0]},
        ]});
        let vectors = openai_vectors(&answer, 3);
        assert_eq!(vectors[0].as_ref().unwrap(), &vec![1.0]);
        assert_eq!(vectors[1].as_ref().unwrap(), &vec![2.0]);
        let missing = vectors[2]
            .as_ref()
            .unwrap_err()
            .source_error()
            .expect("embedding cause");
        assert!(!missing.retryable);
        assert!(missing.message.contains("/data/2/embedding"), "{missing}");
    }

    #[test]
    fn entries_without_an_index_are_placed_by_position() {
        let answer = serde_json::json!({"data": [{"embedding": [1.0]}, {"embedding": [2.0]}]});
        let vectors = openai_vectors(&answer, 2);
        assert_eq!(vectors[0].as_ref().unwrap(), &vec![1.0]);
        assert_eq!(vectors[1].as_ref().unwrap(), &vec![2.0]);
    }

    #[test]
    fn parse_embedding_vector_errors_on_non_numeric_value() {
        let values = vec![serde_json::json!(1.0), serde_json::json!("bad")];

        let err = parse_embedding_vector(&values).unwrap_err();

        assert_eq!(err.to_string(), "embedding value at index 1 is not numeric");
        assert!(matches!(
            err,
            crate::Error::Source(EmbeddingCallError {
                retryable: false,
                ..
            })
        ));
    }

    #[cfg(not(feature = "embedding-http"))]
    #[test]
    fn a_build_without_the_http_client_rejects_remote_embeddings() {
        let error = workers::block_on(call_embeddings(
            &Client,
            "openai",
            "http://127.0.0.1:11434",
            "model",
            "",
            &["text"],
            EMBEDDING_TIMEOUT,
        ))
        .expect("worker runtime")
        .expect_err("the browser build has no remote embedding client");
        let error = error.source_error().expect("embedding cause");
        assert!(!error.retryable && !error.too_long, "{error}");
        assert!(
            error.message.contains("not available in this build"),
            "{error}"
        );
        let limit = workers::block_on(reported_embedding_input_limit(
            &Client,
            "openai",
            "http://127.0.0.1:11434",
            "model",
            "",
            EMBEDDING_LIMIT_PROBE_TIMEOUT,
        ))
        .expect("worker runtime");
        assert_eq!(limit, ReportedLimit::Unreachable);
    }
}
