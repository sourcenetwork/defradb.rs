use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use query::prepared::{PreparedInputKind, PreparedInputMemo, PreparedInputRequest};
use serde_json::{json, Value};

use super::resolve_in_windows;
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

fn provider_failing_after_the_first_request() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for (request_index, stream) in listener.incoming().flatten().enumerate() {
            std::thread::spawn(move || serve_with_status(stream, request_index < 4));
        }
    });
    url
}

fn serve_with_status(stream: TcpStream, succeeds: bool) {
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
    let count = request["input"].as_array().map_or(1, Vec::len);
    let data: Vec<Value> = (0..count)
        .map(|index| json!({ "index": index, "embedding": [1.0] }))
        .collect();
    let (status, body) = if succeeds {
        ("200 OK", json!({ "data": data }).to_string())
    } else {
        (
            "500 Internal Server Error",
            json!({ "error": "failed" }).to_string(),
        )
    };
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = writer.write_all(response.as_bytes());
}

#[test]
fn answers_before_a_failed_window_stay_in_the_request_memo() {
    let url = provider_failing_after_the_first_request();
    let service = embeddings_with_deadline(DEADLINE);
    let requests: Vec<_> = (0..TEXTS)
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
        .collect();
    let request_refs: Vec<_> = requests.iter().collect();
    let memo = PreparedInputMemo::default();
    let error = workers::block_on(resolve_in_windows(&service, Some(&memo), &request_refs))
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("embedding error"));
    assert!(memo.get(&requests[0]).is_some());
    assert!(memo.get(&requests[1023]).is_some());
    assert!(memo.get(&requests[1024]).is_none());
}
