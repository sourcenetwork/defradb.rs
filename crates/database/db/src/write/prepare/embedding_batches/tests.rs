use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use query::prepared::{PreparedInputKind, PreparedInputMemo, PreparedInputRequest};
use serde_json::{json, Value};

use super::{resolve_in_windows, resolve_with_retry};
use crate::remote_inputs::embeddings_with_deadline;

/// How long the provider takes to answer one request.
const DELAY: Duration = Duration::from_millis(600);
/// One window's four batches answer in one `DELAY`; the wave's nine batches
/// need three, past this deadline.
const DEADLINE: Duration = Duration::from_millis(1500);
/// Nine batches of at most 256 texts.
const TEXTS: usize = 2049;

/// An OpenAI-compatible provider on its own threads that answers every
/// request after `DELAY`; returns its URL.
fn slow_provider() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || serve(stream));
        }
    });
    url
}

fn serve(stream: TcpStream) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    loop {
        let mut length = 0;
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
        }
        let mut body = vec![0; length];
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        let request: Value = serde_json::from_slice(&body).unwrap_or_default();
        let count = request["input"].as_array().map_or(1, Vec::len);
        let data: Vec<Value> = (0..count)
            .map(|index| json!({ "index": index, "embedding": [1.0] }))
            .collect();
        std::thread::sleep(DELAY);
        let body = json!({ "data": data }).to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        if writer.write_all(response.as_bytes()).is_err() {
            return;
        }
    }
}

#[test]
fn every_window_of_a_wave_gets_its_own_deadline() {
    let url = slow_provider();
    let service = embeddings_with_deadline(DEADLINE);
    let requests: Vec<_> = (0..TEXTS)
        .map(|index| {
            PreparedInputRequest::new(
                PreparedInputKind::Embedding,
                serde_json::to_vec(&json!({
                    "provider": "openai", "url": url, "model": "windows",
                    "api_key": "", "text": format!("text {index}"),
                }))
                .unwrap(),
            )
        })
        .collect();
    let requests: Vec<_> = requests.iter().collect();
    let answers = workers::block_on(resolve_in_windows(&service, None, &requests))
        .unwrap()
        .unwrap();
    assert_eq!(answers.len(), TEXTS);
}

struct TestProvider {
    url: String,
    calls: Arc<AtomicUsize>,
}

fn provider(fail_text: Option<&str>, failures: usize) -> TestProvider {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let remaining = Arc::new(AtomicUsize::new(failures));
    let fail_text = fail_text.map(str::to_owned);
    let listener_calls = Arc::clone(&calls);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let calls = Arc::clone(&listener_calls);
            let remaining = Arc::clone(&remaining);
            let fail_text = fail_text.clone();
            std::thread::spawn(move || serve_with_status(stream, calls, remaining, fail_text));
        }
    });
    TestProvider { url, calls }
}

fn serve_with_status(
    stream: TcpStream,
    calls: Arc<AtomicUsize>,
    remaining: Arc<AtomicUsize>,
    fail_text: Option<String>,
) {
    calls.fetch_add(1, Ordering::SeqCst);
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let texts: Vec<&str> = match &request["input"] {
        Value::String(text) => vec![text.as_str()],
        Value::Array(texts) => texts.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let count = request["input"].as_array().map_or(1, Vec::len);
    let data: Vec<Value> = (0..count)
        .map(|index| json!({ "index": index, "embedding": [1.0] }))
        .collect();
    let rejected = fail_text.is_some_and(|needle| texts.iter().any(|text| text.contains(&needle)))
        && remaining
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok();
    let (status, body) = if !rejected {
        ("200 OK", json!({ "data": data }).to_string())
    } else {
        (
            "500 Internal Server Error",
            json!({ "error": "failed" }).to_string(),
        )
    };
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = writer.write_all(response.as_bytes());
}

fn requests(url: String) -> Vec<PreparedInputRequest> {
    (0..TEXTS)
        .map(|index| {
            PreparedInputRequest::new(
                PreparedInputKind::Embedding,
                serde_json::to_vec(&json!({
                    "provider": "openai", "url": url, "model": "retained",
                    "api_key": "", "text": format!("text {index}"),
                }))
                .unwrap(),
            )
        })
        .collect()
}

#[test]
fn answers_before_a_failed_batch_stay_in_the_request_memo() {
    let provider = provider(Some("text 1024"), usize::MAX);
    let service = embeddings_with_deadline(DEADLINE);
    let requests = requests(provider.url);
    let request_refs: Vec<_> = requests.iter().collect();
    let memo = PreparedInputMemo::default();
    let error = workers::block_on(resolve_in_windows(&service, Some(&memo), &request_refs))
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("embedding error"));
    assert!(memo.get(&requests[0]).is_some());
    assert!(memo.len() > 1024);
    assert!(memo.get(&requests[1024]).is_none());
}

#[test]
fn a_retry_after_a_failed_window_keeps_answered_windows() {
    let provider = provider(Some("text 1024"), 3);
    let service = embeddings_with_deadline(DEADLINE);
    let mut requests = requests(provider.url);
    requests.truncate(1025);
    let request_refs: Vec<_> = requests.iter().collect();
    let memo = PreparedInputMemo::default();
    let error = workers::block_on(resolve_in_windows(&service, Some(&memo), &request_refs))
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("embedding error"));

    service.invalidate(|_| true);
    let missed = requests[1024].clone();
    let retry_memo = memo.clone();
    workers::block_on(memo.answer_wave(&missed, |wave| async move {
        let request_refs: Vec<_> = wave.iter().collect();
        resolve_in_windows(&service, Some(&retry_memo), &request_refs).await
    }))
    .unwrap()
    .unwrap();

    assert_eq!(provider.calls.load(Ordering::SeqCst), 8);
}

#[test]
fn the_request_retries_only_the_failed_window() {
    let provider = provider(Some("text 1024"), 3);
    let service = embeddings_with_deadline(DEADLINE);
    let mut requests = requests(provider.url);
    requests.truncate(1025);
    let request_refs: Vec<_> = requests.iter().collect();
    let memo = PreparedInputMemo::default();
    let answers = workers::block_on(resolve_with_retry(&service, Some(&memo), &request_refs))
        .unwrap()
        .unwrap();

    assert_eq!(answers.len(), 1025);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 8);
}
