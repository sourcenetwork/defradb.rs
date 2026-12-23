//! A GraphQL response written into the HTTP body as the client reads it.
//!
//! `axum::Json` serializes the whole response into one buffer before the
//! first byte leaves, so an unpaged list read holds its result twice: the
//! result tree and its serialized copy, plus the buffer's last regrowth. Here
//! the tree is consumed as it is written, a chunk at a time, so the server
//! holds the part of the tree not yet written and one chunk, and each row is
//! freed once it is written. A string longer than a chunk, such as a large
//! `Blob`'s hex, is written a chunk's worth at a time too, so no serialized
//! copy of it is ever whole. The bytes are the ones `serde_json::to_vec`
//! writes for the response; one that fits in a chunk keeps its
//! `Content-Length`, a larger one is sent chunked, as Go's server sends it.

use std::convert::Infallible;
use std::io;

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::ser::Formatter;
use serde_json::{map, Value};

use query::executor::QueryResponse;

/// How many bytes a chunk collects before it is handed to the connection.
const CHUNK_BYTES: usize = 64 * 1024;

/// How the response serializes without its data, up to where the rest starts.
const DATA_NULL: &[u8] = b"{\"data\":null";

/// `response` as `application/json`, its body written as it is read.
pub(crate) fn json_response(mut response: QueryResponse) -> Response {
    let data = response.data.take().unwrap_or(Value::Null);
    let mut tail = match serde_json::to_vec(&response) {
        Ok(tail) => tail,
        // What `axum::Json` answers for a value that does not serialize.
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/plain; charset=utf-8"),
                )],
                error.to_string(),
            )
                .into_response()
        }
    };
    debug_assert!(tail.starts_with(DATA_NULL));
    tail.drain(..DATA_NULL.len());

    let mut chunks = Chunks {
        buf: b"{\"data\":".to_vec(),
        open: Vec::new(),
        next: Some(data),
        tail: Some(tail),
    };
    let mut first = chunks.fill();
    let body = if chunks.is_done() {
        // The chunk was reserved before its size was known; a response that
        // fits in it keeps only its own bytes until the connection sends them.
        first.shrink_to_fit();
        Body::from(first)
    } else {
        Body::from_stream(futures::stream::iter(
            std::iter::once(Ok::<_, Infallible>(Bytes::from(first))).chain(chunks),
        ))
    };
    (
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        body,
    )
        .into_response()
}

/// A value whose opening bracket or quote is written and whose rest is being
/// written.
enum Open {
    Array {
        items: std::vec::IntoIter<Value>,
        first: bool,
    },
    Object {
        entries: map::IntoIter,
        first: bool,
    },
    /// A string longer than a chunk, written up to byte `at`.
    String {
        text: String,
        at: usize,
    },
}

/// The response's bytes, written a chunk at a time from the tree it consumes.
struct Chunks {
    buf: Vec<u8>,
    open: Vec<Open>,
    /// The value to write next, its separator and key already written.
    next: Option<Value>,
    /// Everything after the data, closing brace included.
    tail: Option<Vec<u8>>,
}

impl Chunks {
    fn is_done(&self) -> bool {
        self.next.is_none() && self.open.is_empty() && self.tail.is_none()
    }

    /// The next chunk: at least [`CHUNK_BYTES`] unless the response ends
    /// first, longer by at most the one value that crossed the line. A string
    /// longer than a chunk is not one value here: each chunk takes as many of
    /// its bytes as it has room for, which escaping can grow up to six times.
    fn fill(&mut self) -> Vec<u8> {
        let Self {
            buf,
            open,
            next,
            tail,
        } = self;
        buf.reserve(CHUNK_BYTES.saturating_sub(buf.len()));
        while buf.len() < CHUNK_BYTES {
            if let Some(value) = next.take() {
                match value {
                    Value::Array(items) => {
                        buf.push(b'[');
                        open.push(Open::Array {
                            items: items.into_iter(),
                            first: true,
                        });
                    }
                    Value::Object(entries) => {
                        buf.push(b'{');
                        open.push(Open::Object {
                            entries: entries.into_iter(),
                            first: true,
                        });
                    }
                    Value::String(text) if text.len() > CHUNK_BYTES => {
                        buf.push(b'"');
                        open.push(Open::String { text, at: 0 });
                    }
                    leaf => write(buf, &leaf),
                }
                continue;
            }
            match open.last_mut() {
                Some(Open::Array { items, first }) => match items.next() {
                    Some(item) => {
                        if !std::mem::take(first) {
                            buf.push(b',');
                        }
                        *next = Some(item);
                    }
                    None => {
                        buf.push(b']');
                        open.pop();
                    }
                },
                Some(Open::Object { entries, first }) => match entries.next() {
                    Some((key, value)) => {
                        if !std::mem::take(first) {
                            buf.push(b',');
                        }
                        write(buf, &key);
                        buf.push(b':');
                        *next = Some(value);
                    }
                    None => {
                        buf.push(b'}');
                        open.pop();
                    }
                },
                Some(Open::String { text, at }) => {
                    if *at == text.len() {
                        buf.push(b'"');
                        open.pop();
                        continue;
                    }
                    let room = CHUNK_BYTES - buf.len();
                    let mut end = text.floor_char_boundary(*at + room);
                    if end == *at {
                        // Less room than the next character: it goes whole.
                        end = text.ceil_char_boundary(*at + 1);
                    }
                    write_contents(buf, &text[*at..end]);
                    *at = end;
                }
                None => {
                    if let Some(tail) = tail.take() {
                        buf.extend_from_slice(&tail);
                    }
                    break;
                }
            }
        }
        std::mem::take(buf)
    }
}

/// Writes one string or scalar as `serde_json` does.
fn write<T>(buf: &mut Vec<u8>, value: &T)
where
    T: serde::Serialize + ?Sized,
{
    serde_json::to_writer(buf, value).expect("a JSON string or scalar serializes into memory");
}

/// Writes `piece` escaped as `serde_json` escapes it inside a string, without
/// the quotes. `serde_json` escapes each character on its own, so the pieces
/// of a string split at character boundaries write the string's contents.
fn write_contents(buf: &mut Vec<u8>, piece: &str) {
    piece
        .serialize(&mut serde_json::Serializer::with_formatter(buf, Unquoted))
        .expect("a JSON string serializes into memory");
}

/// The compact format, its strings written without their quotes.
struct Unquoted;

impl Formatter for Unquoted {
    fn begin_string<W>(&mut self, _: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        Ok(())
    }

    fn end_string<W>(&mut self, _: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        Ok(())
    }
}

impl Iterator for Chunks {
    type Item = Result<Bytes, Infallible>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.is_done() {
            return None;
        }
        Some(Ok(Bytes::from(self.fill())))
    }
}

#[cfg(test)]
mod tests {
    use axum::body::{to_bytes, HttpBody};
    use futures::StreamExt;
    use query::executor::{GqlExtensions, GqlWarning, QueryResponseError};
    use serde_json::json;

    use super::*;

    /// A list read with rows of every JSON shape: nested objects and arrays,
    /// empty ones, strings that need escaping, and numbers.
    fn rows(count: usize) -> Value {
        Value::Array(
            (0..count)
                .map(|seq| {
                    json!({
                        "_docID": format!("bae-{seq:08}"),
                        "name": format!("\"quoted\"\n\u{1}é-{seq}"),
                        "blob": "ab".repeat(512),
                        "age": seq,
                        "score": seq as f64 / 4.0,
                        "tags": ["a", null, true, [], {}],
                        "author": {"name": "x", "books": [{"title": "t"}, {"title": "u"}]},
                    })
                })
                .collect(),
        )
    }

    async fn served(response: QueryResponse) -> (Option<u64>, Vec<u8>) {
        let answered = json_response(response);
        assert_eq!(answered.status(), StatusCode::OK);
        assert_eq!(answered.headers()[header::CONTENT_TYPE], "application/json");
        let length = answered.body().size_hint().exact();
        let body = to_bytes(answered.into_body(), usize::MAX).await.unwrap();
        (length, body.to_vec())
    }

    #[nuclei::test]
    async fn a_response_larger_than_a_chunk_streams_the_bytes_serde_writes() {
        let response = QueryResponse {
            data: Some(json!({"User": rows(500), "Empty": [], "Count": {"_count": 3}})),
            errors: vec![QueryResponseError::new("partial \"failure\"")],
            extensions: Some(GqlExtensions {
                warnings: vec![GqlWarning {
                    code: "W".into(),
                    message: "m".into(),
                    detail: None,
                }],
            }),
        };
        let expected = serde_json::to_vec(&response).unwrap();
        assert!(expected.len() > 4 * CHUNK_BYTES);

        let (length, body) = served(response).await;

        assert_eq!(length, None, "a large response is sent chunked");
        assert_eq!(
            String::from_utf8(body).unwrap(),
            String::from_utf8(expected).unwrap()
        );
    }

    #[nuclei::test]
    async fn a_response_within_a_chunk_keeps_its_length() {
        for response in [
            QueryResponse::success(json!({"User": rows(2)})),
            QueryResponse::success(Value::Null),
            QueryResponse::error("no such collection"),
            QueryResponse {
                data: Some(json!({"User": []})),
                errors: Vec::new(),
                extensions: None,
            },
        ] {
            let expected = serde_json::to_vec(&response).unwrap();

            let (length, body) = served(response).await;

            assert_eq!(length, Some(expected.len() as u64));
            assert_eq!(body, expected);
        }
    }

    /// The frames of `response`'s body, each as the connection is handed it.
    async fn frames(response: QueryResponse) -> Vec<Bytes> {
        let mut stream = json_response(response).into_body().into_data_stream();
        let mut frames = Vec::new();
        while let Some(frame) = stream.next().await {
            frames.push(frame.unwrap());
        }
        frames
    }

    #[nuclei::test]
    async fn a_string_longer_than_a_chunk_is_written_a_chunk_at_a_time() {
        // A Blob renders as hex, plain ASCII: a chunk takes as many bytes as
        // it has room for. Escapes and multi-byte characters straddle the
        // chunk lines, and each grows when written, up to six times.
        for (text, bound) in [
            ("ab".repeat(8 * CHUNK_BYTES), CHUNK_BYTES + 16),
            (
                "\u{1}é\"\\x€😀".repeat(2 * CHUNK_BYTES),
                6 * CHUNK_BYTES + 16,
            ),
        ] {
            let response = QueryResponse::success(json!({"Coll": [{"blob": text}]}));
            let expected = serde_json::to_vec(&response).unwrap();

            let frames = frames(response).await;

            assert_eq!(frames.concat(), expected);
            let largest = frames.iter().map(Bytes::len).max().unwrap();
            assert!(
                largest <= bound,
                "a frame of {largest} bytes, the bound is {bound}"
            );
        }
    }

    #[nuclei::test]
    async fn a_response_within_a_chunk_holds_only_its_bytes() {
        let response = QueryResponse::success(json!({"create_User": [{"_docID": "bae-1"}]}));
        let expected = serde_json::to_vec(&response).unwrap();

        let held = json_response(response)
            .into_body()
            .into_data_stream()
            .next()
            .await
            .unwrap()
            .unwrap()
            .try_into_mut()
            .expect("the body is the chunk's only owner");

        assert_eq!(&held[..], &expected[..]);
        assert_eq!(held.capacity(), expected.len());
    }
}
