//! Tests for the HTTP client

use cli::commands::client::http_client::{
    GraphQLError, GraphQLRequest, GraphQLResponse, HttpClient,
};
use core::sync::atomic::{AtomicUsize, Ordering};
use net::http::StatusCode;
use std::io::{Read, Write};
use std::net::TcpListener;

#[test]
fn test_http_client_new() {
    let client = HttpClient::new("http://localhost:9181/", &edge::testing::edge()).unwrap();
    assert_eq!(client.base_url(), "http://localhost:9181");
}

#[test]
fn test_http_client_new_invalid_url() {
    let result = HttpClient::new("not-a-valid-url", &edge::testing::edge());
    assert!(result.is_err());
}

#[test]
fn test_graphql_request_serialization() {
    let request = GraphQLRequest {
        query: "{ Users { name } }".to_string(),
        variables: None,
        operation_name: None,
        txn_id: None,
    };
    let json = serde_json::to_string(&request).unwrap();
    assert!(json.contains("query"));
    assert!(!json.contains("variables"));
}

#[test]
fn test_graphql_request_with_txn_id() {
    let request = GraphQLRequest {
        query: "{ Users { name } }".to_string(),
        variables: None,
        operation_name: None,
        txn_id: Some("12345".to_string()),
    };
    let json = serde_json::to_string(&request).unwrap();
    assert!(json.contains("\"txn_id\":\"12345\""));
}

#[test]
fn test_graphql_response_has_errors() {
    let response = GraphQLResponse {
        data: None,
        errors: vec![GraphQLError {
            message: "error".to_string(),
            extensions: None,
        }],
        extensions: None,
    };
    assert!(response.has_errors());
    assert_eq!(response.error_message(), "error");
}

#[test]
fn test_graphql_response_no_errors() {
    let response = GraphQLResponse {
        data: Some(serde_json::json!({})),
        errors: vec![],
        extensions: None,
    };
    assert!(!response.has_errors());
}

#[test]
fn test_is_retryable_status_service_unavailable() {
    assert!(HttpClient::is_retryable_status(
        StatusCode::SERVICE_UNAVAILABLE
    ));
}

#[test]
fn test_is_retryable_status_too_many_requests() {
    assert!(HttpClient::is_retryable_status(
        StatusCode::TOO_MANY_REQUESTS
    ));
}

#[test]
fn test_is_retryable_status_internal_server_error() {
    assert!(HttpClient::is_retryable_status(
        StatusCode::INTERNAL_SERVER_ERROR
    ));
}

#[test]
fn test_is_retryable_status_bad_gateway() {
    assert!(HttpClient::is_retryable_status(StatusCode::BAD_GATEWAY));
}

#[test]
fn test_is_retryable_status_gateway_timeout() {
    assert!(HttpClient::is_retryable_status(StatusCode::GATEWAY_TIMEOUT));
}

#[test]
fn test_is_retryable_status_request_timeout() {
    assert!(HttpClient::is_retryable_status(StatusCode::REQUEST_TIMEOUT));
}

#[test]
fn test_is_not_retryable_bad_request() {
    assert!(!HttpClient::is_retryable_status(StatusCode::BAD_REQUEST));
}

#[test]
fn test_is_not_retryable_not_found() {
    assert!(!HttpClient::is_retryable_status(StatusCode::NOT_FOUND));
}

#[test]
fn test_is_not_retryable_unauthorized() {
    assert!(!HttpClient::is_retryable_status(StatusCode::UNAUTHORIZED));
}

#[test]
fn test_is_not_retryable_forbidden() {
    assert!(!HttpClient::is_retryable_status(StatusCode::FORBIDDEN));
}

#[test]
fn test_is_not_retryable_ok() {
    assert!(!HttpClient::is_retryable_status(StatusCode::OK));
}

#[test]
fn test_retry_constants() {
    // Verify retry configuration values are sensible
    assert_eq!(cli::commands::client::http_client::MAX_RETRIES, 3);
    assert_eq!(cli::commands::client::http_client::INITIAL_BACKOFF_MS, 100);
    assert!(cli::commands::client::http_client::RETRYABLE_STATUS_CODES.contains(&503));
    assert!(cli::commands::client::http_client::RETRYABLE_STATUS_CODES.contains(&429));
    assert!(cli::commands::client::http_client::RETRYABLE_STATUS_CODES.contains(&500));
}

/// A server on `127.0.0.1` that answers every request with `reply`, or closes
/// the connection unanswered when there is none, and counts the requests.
fn canned_server(reply: Option<String>) -> (String, &'static AtomicUsize) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits: &'static AtomicUsize = Box::leak(Box::new(AtomicUsize::new(0)));
    let counted = hits;
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&buf[..read]),
                }
            }
            counted.fetch_add(1, Ordering::SeqCst);
            if let Some(reply) = &reply {
                let _ = stream.write_all(reply.as_bytes());
            }
        }
    });
    (url, hits)
}

fn reply(status: &str, body: &str) -> Option<String> {
    Some(format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ))
}

#[test]
fn a_write_is_resent_only_when_the_answer_says_aborted() {
    for (answer, expected) in [
        (
            reply(
                "503 Service Unavailable",
                r#"{"error":"database is closed","outcome":"aborted"}"#,
            ),
            4,
        ),
        (
            reply(
                "503 Service Unavailable",
                r#"{"error":"may have landed","outcome":"indeterminate"}"#,
            ),
            1,
        ),
        (reply("500 Internal Server Error", r#"{"error":"boom"}"#), 1),
    ] {
        let (url, hits) = canned_server(answer);
        let edge = edge::testing::edge();
        let client = HttpClient::new(&url, &edge).unwrap();
        let error = edge
            .block_on(client.graphql("mutation { add_User(input: {}) { _docID } }", None, None))
            .unwrap()
            .expect_err("the write failed");
        assert_eq!(hits.load(Ordering::SeqCst), expected, "{error}");
    }
}

#[test]
fn a_read_keeps_its_retries() {
    let (url, hits) = canned_server(reply("500 Internal Server Error", r#"{"error":"boom"}"#));
    let edge = edge::testing::edge();
    let client = HttpClient::new(&url, &edge).unwrap();
    edge.block_on(client.schema())
        .unwrap()
        .expect_err("the read failed");
    assert_eq!(hits.load(Ordering::SeqCst), 4);
}

#[test]
fn a_graphql_read_keeps_its_retries() {
    let (url, hits) = canned_server(reply("500 Internal Server Error", r#"{"error":"boom"}"#));
    let edge = edge::testing::edge();
    let client = HttpClient::new(&url, &edge).unwrap();
    edge.block_on(client.graphql("query { User { name } }", None, None))
        .unwrap()
        .expect_err("the read failed");
    assert_eq!(hits.load(Ordering::SeqCst), 4);
}
