//! Sending a text whole and cutting it only when the provider refuses it as
//! too long (`proofs/lean/EmbeddingInputLimit.lean`).
//!
//! Every text goes to the provider whole, unless its field sets `maxTokens`,
//! which cuts it first to that many characters (the unit `@chunk` widths
//! count, so a chunk within its width is never cut). Only a text the provider
//! refuses as longer than the model takes is cut, to the model's limit in
//! UTF-8 bytes, and sent again; a second refusal halves the cut once more,
//! and a third refusal is the answer. A refused request of several texts
//! does not say which was too long, so its texts are first sent again one
//! by one, and only a text refused alone is cut; the cut texts of a retry are
//! sent one by one too, so one still too long never halves another. These
//! single sends go `SINGLE_TEXT_CONCURRENCY` at a time. A failure other than
//! a refusal fails the whole round trip, which the inputs service retries.
//! Without a limit to cut to the refusal is the answer, as the provider gave
//! it.

use std::future::Future;
use std::time::Duration;

use super::{
    call_embeddings, truncate_embedding_input, Client, EmbeddingCallError, SINGLE_TEXT_CONCURRENCY,
};

/// How many times a refused text is cut and sent again before the refusal is
/// the answer: once at the model's limit, once at half of it, so a text never
/// loops. With the resend of a refused batch one text at a time, a text is
/// sent at most four times.
pub const MAX_TRUNCATED_RETRIES: u32 = 2;

/// Where the limit a refused text is cut to comes from. It is asked only once
/// a provider refused a text as too long, so a text that fits costs nothing
/// more than its request.
pub trait RefusalLimit {
    /// The model's input limit in tokens, when one is known.
    fn limit(&self) -> impl Future<Output = Option<u32>>;
}

/// A limit known without asking anyone: the field's `maxTokens` or a
/// supported model's published limit.
impl RefusalLimit for Option<u32> {
    fn limit(&self) -> impl Future<Output = Option<u32>> {
        std::future::ready(*self)
    }
}

/// `text` cut to at most `chars` characters, the unit `maxTokens` and
/// `@chunk` widths count.
pub fn cut_to_chars(text: &str, chars: u32) -> &str {
    match text.char_indices().nth(chars as usize) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

/// Whether a provider's answer with `status` and `body` refuses the input as
/// longer than the model takes: a client error, or the server error Ollama
/// answers with, whose text names the context length, the input length or
/// too many tokens.
#[cfg(any(feature = "embedding-http", test))]
pub(super) fn is_too_long(status: u16, body: &str) -> bool {
    const SIGNS: &[&str] = &[
        "context length",
        "context_length",
        "maximum input",
        "input length",
        "too many tokens",
        "too long",
        "exceeds the maximum",
    ];
    let body = body.to_ascii_lowercase();
    matches!(status, 400 | 413 | 422 | 500) && SIGNS.iter().any(|sign| body.contains(sign))
}

/// The limit a refusal names, as OpenAI's "maximum context length is 8192
/// tokens" or "maximum input length of 512 tokens" do: the first number
/// after "maximum" or "limit". Comma-separated thousands are one number.
pub fn limit_in_refusal(message: &str) -> Option<u32> {
    let lower = message.to_ascii_lowercase();
    let after = ["maximum", "limit"]
        .iter()
        .filter_map(|word| lower.find(word).map(|at| at + word.len()))
        .min()?;
    let digits: String = lower[after..]
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .filter(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok().filter(|limit| *limit > 0)
}

fn allowed_retry_bytes(limit: u32, retry: u32) -> u32 {
    (limit >> retry).max(1)
}

fn named_refusal_limit(answers: &Answers, refused: &[usize]) -> Option<u32> {
    refused.iter().find_map(|&index| {
        answers[index]
            .as_ref()
            .err()
            .and_then(crate::Error::source_error)
            .and_then(|error| limit_in_refusal(&error.message))
    })
}

fn error_is_too_long(error: &crate::Error) -> bool {
    error.source_error().is_some_and(|error| error.too_long)
}

/// Each text's answer to a request: a vector, or a refusal as too long.
type Answers = Vec<crate::Result<Vec<f64>>>;

/// `texts` sent one per request, [`SINGLE_TEXT_CONCURRENCY`] at a time, each
/// answered on its own. A failure other than a refusal is the error, as it
/// is for the first send, so the round trip is retried as a whole rather than
/// failing one text for good.
#[allow(clippy::too_many_arguments)]
async fn send_each(
    client: &Client,
    provider: &str,
    url: &str,
    model: &str,
    api_key: &str,
    texts: &[&str],
    timeout: Duration,
) -> crate::Result<Answers> {
    let mut answers = Vec::with_capacity(texts.len());
    for wave in texts.chunks(SINGLE_TEXT_CONCURRENCY) {
        let sent = futures::future::join_all(wave.iter().map(|text| {
            call_embeddings(
                client,
                provider,
                url,
                model,
                api_key,
                std::slice::from_ref(text),
                timeout,
            )
        }))
        .await;
        for answer in sent {
            let answer = match answer {
                Ok(mut answer) => answer.pop().unwrap_or_else(|| {
                    Err(EmbeddingCallError::final_error(
                        "embedding response missing /data/0/embedding",
                    )
                    .into())
                }),
                Err(error) => Err(error),
            };
            match answer {
                Err(error) if !error_is_too_long(&error) => return Err(error),
                answer => answers.push(answer),
            }
        }
    }
    Ok(answers)
}

/// [`call_embeddings`] for `texts`, sent whole, with each text the provider
/// refuses as too long cut and sent again as the module says.
#[allow(clippy::too_many_arguments)]
pub async fn call_embeddings_fitting<L>(
    client: &Client,
    provider: &str,
    url: &str,
    model: &str,
    api_key: &str,
    texts: &[&str],
    timeout: Duration,
    limit: &L,
) -> crate::Result<Vec<crate::Result<Vec<f64>>>>
where
    L: RefusalLimit,
{
    let mut sent: Vec<String> = texts.iter().map(|text| (*text).to_owned()).collect();
    let mut answers =
        match call_embeddings(client, provider, url, model, api_key, texts, timeout).await {
            Ok(answers) => answers,
            Err(error) if error_is_too_long(&error) && texts.len() > 1 => {
                send_each(client, provider, url, model, api_key, texts, timeout).await?
            }
            Err(error) if error_is_too_long(&error) => vec![Err(error)],
            Err(error) => return Err(error),
        };
    let mut known: Option<Option<u32>> = None;
    for retry in 0..MAX_TRUNCATED_RETRIES {
        let refused: Vec<usize> = answers
            .iter()
            .enumerate()
            .filter(|(_, answer)| matches!(answer, Err(error) if error_is_too_long(error)))
            .map(|(index, _)| index)
            .collect();
        if refused.is_empty() {
            break;
        }
        let cap = match known {
            Some(cap) => cap,
            None => {
                let named = named_refusal_limit(&answers, &refused);
                let cap = limit.limit().await.or(named);
                known = Some(cap);
                cap
            }
        };
        let Some(cap) = cap else {
            break;
        };
        let bytes = allowed_retry_bytes(cap, retry);
        for &index in &refused {
            let cut = truncate_embedding_input(&sent[index], bytes).len();
            sent[index].truncate(cut);
        }
        tracing::warn!(
            provider,
            model,
            texts = refused.len(),
            bytes,
            "the embedding provider refused input as too long; sending it again cut to the model's limit"
        );
        let again: Vec<&str> = refused.iter().map(|&index| sent[index].as_str()).collect();
        let retried = send_each(client, provider, url, model, api_key, &again, timeout).await?;
        for (index, answer) in refused.iter().zip(retried) {
            answers[*index] = answer;
        }
    }
    Ok(answers)
}

/// [`call_embeddings_fitting`] for one text.
#[allow(clippy::too_many_arguments)]
pub async fn call_embedding_fitting<L>(
    client: &Client,
    provider: &str,
    url: &str,
    model: &str,
    api_key: &str,
    text: &str,
    timeout: Duration,
    limit: &L,
) -> crate::Result<Vec<f64>>
where
    L: RefusalLimit,
{
    call_embeddings_fitting(
        client,
        provider,
        url,
        model,
        api_key,
        &[text],
        timeout,
        limit,
    )
    .await?
    .pop()
    .unwrap_or_else(|| {
        Err(EmbeddingCallError::final_error("embedding response missing /data/0/embedding").into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_told_from_other_client_errors_by_its_text() {
        assert!(is_too_long(
            400,
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens"}}"#
        ));
        assert!(is_too_long(
            500,
            r#"{"error":"the input length exceeds the context length"}"#
        ));
        assert!(!is_too_long(400, r#"{"error":"invalid model"}"#));
        assert!(!is_too_long(503, "context length"));
    }

    #[test]
    fn a_refusal_names_its_limit_after_maximum_or_limit() {
        assert_eq!(
            limit_in_refusal(
                "This model's maximum context length is 8192 tokens, however you requested 9000"
            ),
            Some(8192)
        );
        assert_eq!(
            limit_in_refusal("This model's maximum context length is 8,192 tokens"),
            Some(8192)
        );
        assert_eq!(
            limit_in_refusal("input exceeds the limit of 512 tokens"),
            Some(512)
        );
        assert_eq!(limit_in_refusal("input too long"), None);
    }

    #[test]
    fn any_refusal_may_name_the_limit() {
        let answers: Answers = vec![
            Err(EmbeddingCallError::final_error("input too long").into()),
            Err(EmbeddingCallError::final_error("maximum context length is 8,192 tokens").into()),
        ];

        assert_eq!(named_refusal_limit(&answers, &[0, 1]), Some(8192));
    }

    #[test]
    fn a_retry_never_cuts_below_one_byte() {
        assert_eq!(allowed_retry_bytes(1, 0), 1);
        assert_eq!(allowed_retry_bytes(1, 1), 1);
        assert_eq!(allowed_retry_bytes(16, 1), 8);
    }

    #[test]
    fn a_text_is_cut_to_whole_characters() {
        assert_eq!(cut_to_chars("été café", 3), "été");
        assert_eq!(cut_to_chars("short", 20), "short");
    }
}
