//! A body read past the request's time limit: reading it fails as a timeout,
//! whether the body stalled or had a piece ready, and the limit still holds
//! for every read after that one.

use std::time::Duration;

use edge::Task;
use futures::{AsyncReadExt, AsyncWriteExt, FutureExt, StreamExt};
use net::http::{Client, Response};
use nuclei::net::TcpListener;

const LIMIT: Duration = Duration::from_millis(500);

/// Send the answer immediately and any tail only after the short deadline.
/// Hold the connection until the client leaves, even when no body arrives.
async fn serving(answer: &'static [u8], tail: &'static [u8]) -> (String, Task<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let address = listener.get_ref().local_addr().expect("an address");
    let server = edge::testing::edge().spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("a connection");
        let (mut head, mut byte) = (Vec::new(), [0]);
        while !head.ends_with(b"\r\n\r\n") {
            socket
                .read_exact(&mut byte)
                .await
                .expect("the request head");
            head.push(byte[0]);
        }
        socket.write_all(answer).await.expect("the answer");
        if !tail.is_empty() {
            nuclei::time::sleep(LIMIT * 2).await;
            socket.write_all(tail).await.expect("the delayed body");
        }
        let _ = socket.read(&mut byte).await;
    });
    (format!("http://{address}/"), server)
}

/// The head of a 1024-byte body and none of its bytes.
async fn stalling() -> (String, Task<()>) {
    serving(b"HTTP/1.1 200 OK\r\ncontent-length: 1024\r\n\r\n", b"").await
}

async fn stalled_response(url: String) -> Response {
    Client::builder(edge::testing::edge())
        .no_proxy()
        .build()
        .expect("a client")
        .get(url)
        .timeout(LIMIT)
        .send()
        .await
        .expect("the head before the limit")
}

// The short limit can expire after the head. The outer bound fires before
// the long limit, so a missing or reversed deadline cannot pass by waiting.
const LONG: Duration = Duration::from_secs(20);
const WATCHDOG: Duration = Duration::from_secs(8);

fn read_body(
    client_limit: Duration,
    request_limit: Option<Duration>,
    tail: &'static [u8],
) -> net::Result<bytes::Bytes> {
    edge::testing::edge()
        .block_on(async {
            nuclei::time::timeout(WATCHDOG, async {
                let (url, _server) =
                    serving(b"HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\n", tail).await;
                let request = Client::builder(edge::testing::edge())
                    .no_proxy()
                    .timeout(client_limit)
                    .build()
                    .expect("a client")
                    .get(url);
                let request = match request_limit {
                    Some(limit) => request.timeout(limit),
                    None => request,
                };
                let response = request.send().await.expect("the head before either limit");
                response.bytes().await
            })
            .await
            .expect("body read exceeded the independent test bound")
        })
        .unwrap()
}

#[test]
fn the_client_limit_covers_a_stalled_body() {
    let error = read_body(LIMIT, None, b"").unwrap_err();
    assert!(error.is_timeout() && !error.is_connect(), "{error}");
}

#[test]
fn a_longer_request_limit_allows_a_body_past_the_client_limit() {
    let bytes = read_body(LIMIT, Some(LONG), b"abc").unwrap();
    assert_eq!(&bytes[..], b"abc");
}

#[test]
fn a_shorter_request_limit_ends_the_body_read_before_the_client_limit() {
    let error = read_body(LONG, Some(LIMIT), b"").unwrap_err();
    assert!(error.is_timeout() && !error.is_connect(), "{error}");
}

#[test]
fn a_stalled_body_stream_gives_one_timeout_then_ends() {
    edge::testing::edge()
        .block_on(async {
            let (url, _server) = stalling().await;
            let mut stream = stalled_response(url).await.bytes_stream();

            let first = stream.next().await;

            assert!(
                matches!(&first, Some(Err(error)) if error.is_timeout()),
                "{first:?}"
            );
            for _ in 0..2 {
                let next = stream.next().now_or_never();
                assert!(matches!(next, Some(None)), "{next:?}");
            }
        })
        .unwrap();
}

#[test]
fn every_chunk_read_past_the_limit_times_out_at_once() {
    edge::testing::edge()
        .block_on(async {
            let (url, _server) = stalling().await;
            let mut response = stalled_response(url).await;

            let first = response.chunk().await;
            let second = response.chunk().now_or_never();

            assert!(first.is_err_and(|error| error.is_timeout()));
            assert!(
                second.is_some_and(|read| read.is_err_and(|error| error.is_timeout())),
                "a read past the limit waits for nothing"
            );
        })
        .unwrap();
}

#[test]
fn a_piece_ready_past_the_limit_gives_the_timeout() {
    edge::testing::edge()
        .block_on(async {
            let (url, _server) =
                serving(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\nbody", b"").await;
            let mut stream = stalled_response(url).await.bytes_stream();
            nuclei::time::sleep(LIMIT * 2).await;

            let first = stream.next().await;

            assert!(
                matches!(&first, Some(Err(error)) if error.is_timeout()),
                "{first:?}"
            );
            assert!(matches!(stream.next().now_or_never(), Some(None)));
        })
        .unwrap();
}
