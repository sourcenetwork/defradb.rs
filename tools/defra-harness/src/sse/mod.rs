//! Server-sent event subscriptions to a node's `/api/v0/events`.

mod events;

use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::task::JoinHandle;

use crate::error::WrapErr;
use crate::Result;

pub use events::{SseEvents, SseWaitError};

const SSE_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const SSE_ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(5);

/// Open an SSE connection to `/api/v0/events?event=topic-peer-event`.
///
/// Waits for the HTTP connection to be established before returning,
/// ensuring the server-side subscription is active.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a facade over the stream's typed wait error, wrapped at this boundary"
    )
)]
pub async fn open_peer_events_sse(api_url: &str) -> Result<(JoinHandle<()>, SseEvents)> {
    open_events_sse(api_url, "topic-peer-event").await
}

/// Open an SSE connection to `/api/v0/events` with an event filter.
///
/// Waits for the HTTP connection to be established before returning,
/// ensuring the server-side event bus subscription is active and no
/// events will be missed.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a facade over the stream's typed wait error, wrapped at this boundary"
    )
)]
pub async fn open_events_sse(
    api_url: &str,
    event_filter: &str,
) -> Result<(JoinHandle<()>, SseEvents)> {
    open_events_sse_with_timeouts(
        api_url,
        event_filter,
        SSE_CONNECT_TIMEOUT,
        SSE_ERROR_BODY_TIMEOUT,
    )
    .await
}

async fn open_events_sse_with_timeouts(
    api_url: &str,
    event_filter: &str,
    connect_timeout: Duration,
    error_body_timeout: Duration,
) -> Result<(JoinHandle<()>, SseEvents)> {
    let url = format!("{}/api/v0/events?event={}", api_url, event_filter);
    let response = tokio::time::timeout(connect_timeout, reqwest::Client::new().get(&url).send())
        .await
        .map_err(|_| crate::error::err!("timed out opening SSE events at {url}"))?
        .wrap_err_with(|| format!("failed to open SSE events at {url}"))?;
    let status = response.status();
    if !status.is_success() {
        let body = match tokio::time::timeout(error_body_timeout, response.text()).await {
            Ok(result) => result.unwrap_or_default(),
            Err(_) => {
                return Err(crate::error::err!(
                    "timed out reading the SSE error response from {url} with {status}"
                ));
            }
        };
        return Err(crate::error::err!(
            "SSE events request failed with {status}: {}",
            body.trim()
        ));
    }

    let events = SseEvents::new();
    let received = events.clone();
    let handle = tokio::spawn(async move {
        match collect(response, &received).await {
            Ok(()) => received.fail("the server ended the event stream"),
            Err(error) => received.fail(error.to_string()),
        }
    });

    Ok((handle, events))
}

async fn collect(response: reqwest::Response, events: &SseEvents) -> Result<()> {
    use futures::StreamExt;

    let mut buf: Vec<u8> = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.wrap_err("SSE stream failed")?;
        buf.extend_from_slice(&chunk);
        while let Some(pos) = buf.windows(2).position(|pair| pair == b"\n\n") {
            let block: Vec<u8> = buf.drain(..pos + 2).collect();
            if let Some(event) = next_event(&block[..pos])? {
                events.push(event);
            }
        }
    }
    Ok(())
}

/// The JSON of an `event: next` block, decoded once the whole block is here so
/// a character split across chunks arrives intact. Other blocks, such as
/// keep-alives, are `None`; a block that cannot be read is an error naming it.
fn next_event(block: &[u8]) -> Result<Option<Value>> {
    let block = std::str::from_utf8(block).map_err(|_| {
        crate::error::err!("SSE block is not UTF-8: {}", String::from_utf8_lossy(block))
    })?;
    let mut event_type = "";
    let mut data = "";
    for line in block.lines() {
        if let Some(rest) = line.strip_prefix("event:") {
            event_type = rest.trim();
        } else if let Some(rest) = line.strip_prefix("data:") {
            data = rest.trim();
        }
    }
    if event_type != "next" {
        return Ok(None);
    }
    serde_json::from_str(data)
        .map(Some)
        .wrap_err_with(|| format!("SSE next event is not JSON: {data}"))
}

/// Wait until at least `expected_count` events have been collected, or timeout.
///
/// Returns the events on success. A timeout or stream failure returns an
/// error; callers that need the events collected before a failure use
/// [`SseEvents::wait_until`] directly.
pub async fn wait_for_peer_events(
    events: &SseEvents,
    expected_count: usize,
    timeout: Duration,
) -> Result<Vec<Value>> {
    let collected = events
        .wait_until(timeout, |events| events.len() >= expected_count)
        .await
        .map_err(|failure| crate::error::err!("{failure}"))?;
    Ok(Vec::clone(&collected))
}

/// Open an SSE connection to `/api/v0/events?event=update`.
///
/// Subscribes to document update events emitted when P2P blocks are merged.
/// Waits for the connection to be established before returning.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a facade over the stream's typed wait error, wrapped at this boundary"
    )
)]
pub async fn open_merge_events_sse(api_url: &str) -> Result<(JoinHandle<()>, SseEvents)> {
    open_events_sse(api_url, "update").await
}

/// Wait until at least `count` update events have been collected, or panic.
pub async fn wait_for_merge_events(events: &SseEvents, count: usize, timeout: Duration) {
    if let Err(failure) = events
        .wait_until(timeout, |events| events.len() >= count)
        .await
    {
        panic!("failed waiting for {count} update events: {failure}");
    }
}

/// Open an SSE connection to `/api/v0/events?event=acp-cache-invalidated`.
///
/// Subscribes to ACP cache invalidation events emitted when the light client
/// detects a module state root change and invalidates stale cache entries.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a facade over the stream's typed wait error, wrapped at this boundary"
    )
)]
pub async fn open_acp_events_sse(api_url: &str) -> Result<(JoinHandle<()>, SseEvents)> {
    open_events_sse(api_url, "acp-cache-invalidated").await
}

fn height(event: &Value) -> Option<u64> {
    event.pointer("/data/height").and_then(Value::as_u64)
}

/// Wait until an `acp-cache-invalidated` event arrives with `height > min_height`.
///
/// Used after Vera ACP mutations (set_relationship, register_object) to wait
/// for DefraDB's light client to pick up the state root change and invalidate
/// its cache, so subsequent queries reflect the new permissions.
pub async fn wait_for_acp_invalidation(events: &SseEvents, min_height: u64, timeout: Duration) {
    let start = Instant::now();
    let above = |events: &[Value]| events.iter().filter_map(height).any(|h| h > min_height);
    match events.wait_until(timeout, above).await {
        Ok(current) => {
            let invalidated = current.iter().filter_map(height).find(|h| *h > min_height);
            eprintln!(
                "[defra-harness]   ACP cache invalidated at height {} (waited {:.2}s)",
                invalidated.unwrap_or_default(),
                start.elapsed().as_secs_f64()
            );
        }
        Err(failure) => {
            panic!("failed waiting for ACP cache invalidation above height {min_height}: {failure}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_character_split_across_chunks_is_decoded_whole() {
        let block = "event: next\ndata: {\"name\":\"café\"}\n\n".as_bytes();
        let split = block.iter().position(|&b| b == 0xC3).expect("é") + 1;
        let (first, second) = block.split_at(split);
        let chunks =
            futures::stream::iter([Ok::<_, std::io::Error>(first.to_vec()), Ok(second.to_vec())]);
        let response =
            reqwest::Response::from(http::Response::new(reqwest::Body::wrap_stream(chunks)));
        let events = SseEvents::new();

        collect(response, &events)
            .await
            .expect("the stream ends cleanly");

        assert_eq!(
            events.snapshot().as_slice(),
            &[serde_json::json!({"name": "café"})]
        );
    }

    #[test]
    fn only_next_blocks_are_events() {
        assert_eq!(next_event(b"event: ping\ndata: {}").expect("a ping"), None);
    }

    #[test]
    fn a_malformed_next_block_is_an_error_naming_it() {
        let error = next_event(b"event: next\ndata: {broken").expect_err("not JSON");
        assert!(error.to_string().contains("{broken"), "{error}");
        let error = next_event(b"event: next\ndata: \xff").expect_err("not UTF-8");
        assert!(error.to_string().contains("not UTF-8"), "{error}");
    }

    #[tokio::test]
    async fn a_malformed_event_fails_the_stream() {
        let chunks = futures::stream::iter([Ok::<_, std::io::Error>(
            b"event: next\ndata: {broken\n\n".to_vec(),
        )]);
        let response =
            reqwest::Response::from(http::Response::new(reqwest::Body::wrap_stream(chunks)));

        let error = collect(response, &SseEvents::new())
            .await
            .expect_err("a malformed event must not be dropped");
        assert!(error.to_string().contains("{broken"), "{error}");
    }

    #[tokio::test]
    async fn connection_setup_has_a_deadline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let address = listener.local_addr().expect("test server address");
        let server = std::thread::spawn(move || {
            let _connection = listener.accept().expect("accept request");
            std::thread::sleep(Duration::from_secs(1));
        });

        let error = match open_events_sse_with_timeouts(
            &format!("http://{address}"),
            "next",
            Duration::from_millis(50),
            Duration::from_secs(1),
        )
        .await
        {
            Ok((handle, _events)) => {
                handle.abort();
                panic!("headers must arrive before the deadline");
            }
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("timed out opening SSE events"),
            "{error}"
        );
        server.join().expect("test server task");
    }

    #[tokio::test]
    async fn an_error_response_body_has_a_deadline() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let address = listener.local_addr().expect("test server address");
        let server = std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().expect("accept request");
            let mut request = [0; 1024];
            let _read = connection.read(&mut request).expect("read request");
            connection
                .write_all(
                    b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 100\r\n\r\npartial",
                )
                .expect("write incomplete response");
            std::thread::sleep(Duration::from_secs(1));
        });

        let error = match open_events_sse_with_timeouts(
            &format!("http://{address}"),
            "next",
            Duration::from_secs(1),
            Duration::from_millis(50),
        )
        .await
        {
            Ok((handle, _events)) => {
                handle.abort();
                panic!("the error body must complete before the deadline");
            }
            Err(error) => error,
        };
        assert!(
            error
                .to_string()
                .contains("timed out reading the SSE error response"),
            "{error}"
        );
        assert!(
            error.to_string().contains("500 Internal Server Error"),
            "{error}"
        );
        server.join().expect("test server task");
    }
}
