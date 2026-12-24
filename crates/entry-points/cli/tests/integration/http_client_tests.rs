//! Tests for the HTTP client

use cli::commands::client::http_client::{
    GraphQLError, GraphQLRequest, GraphQLResponse, HttpClient,
};
use core::sync::atomic::{AtomicUsize, Ordering};
use net::http::StatusCode;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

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
        commits: false,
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
        commits: false,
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
/// the connection unanswered when there is none, and counts the requests. It
/// reads each request whole first, so closing the connection never resets an
/// answer the client has not read yet.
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
            let head_end = request
                .windows(4)
                .position(|end| end == b"\r\n\r\n")
                .map_or(request.len(), |at| at + 4);
            let length = String::from_utf8_lossy(&request[..head_end])
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while request.len() < head_end + length {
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

/// A write is resent only when the answer says the server refused it before
/// it could land (`outcome: aborted`). A 429 or an unmarked 503 is never
/// resent: admission queues the request instead of refusing it, so no write
/// path answers those, and a resend could apply a write that landed
/// (`defra.txn.commit_outcome.no_resend`).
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
        (
            reply("429 Too Many Requests", r#"{"error":"slow down"}"#),
            1,
        ),
        (reply("503 Service Unavailable", r#"{"error":"busy"}"#), 1),
    ] {
        let (url, hits) = canned_server(answer);
        let edge = edge::testing::edge();
        let client = HttpClient::new(&url, &edge).unwrap();
        let error = edge
            .block_on(client.graphql(
                "mutation { add_User(input: {}) { _docID } }",
                None,
                None,
                None,
            ))
            .unwrap()
            .expect_err("the write failed");
        assert_eq!(hits.load(Ordering::SeqCst), expected, "{error}");
    }
}

#[test]
fn an_unscoped_index_listing_keeps_its_retries_and_transaction_header() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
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
            let head = String::from_utf8_lossy(&request).into_owned();
            recorded.lock().unwrap().push(head.clone());
            let body = r#"{"error":"boom"}"#;
            let answer = reply("500 Internal Server Error", body).unwrap();
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    let edge = edge::testing::edge();
    let client = HttpClient::new(&url, &edge).unwrap();
    edge.block_on(client.index_listing_all(Some("7")))
        .unwrap()
        .expect_err("the read failed");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 4);
    assert!(
        seen.iter().all(|head| head
            .lines()
            .any(|line| line.eq_ignore_ascii_case("x-defradb-tx: 7"))),
        "every retry carries the transaction header: {seen:?}"
    );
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
    edge.block_on(client.graphql("query { User { name } }", None, None, None))
        .unwrap()
        .expect_err("the read failed");
    assert_eq!(hits.load(Ordering::SeqCst), 4);
}

#[test]
fn named_mutation_does_not_retry_after_lost_response() {
    let (url, hits) = canned_server(None);
    let edge = edge::testing::edge();
    let client = HttpClient::new(&url, &edge).unwrap();
    let error = edge
        .block_on(client.graphql(
            "query Read { User { name } } mutation Write($name: String!) { add_User(input: {name: $name}) { _docID } }",
            Some(serde_json::json!({"name": "Ann"})),
            Some("Write".to_owned()),
            None,
        ))
        .unwrap()
        .expect_err("the mutation's response was lost");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        error.commit_outcome(),
        Some(defra_core::CommitOutcome::Indeterminate)
    );
}

#[test]
fn named_query_can_retry_even_after_a_mutation_definition() {
    let (url, hits) = canned_server(reply("500 Internal Server Error", r#"{"error":"boom"}"#));
    let edge = edge::testing::edge();
    let client = HttpClient::new(&url, &edge).unwrap();
    let error = edge
        .block_on(client.graphql(
            "mutation Write { add_User(input: {}) { _docID } } query Read { User { name } }",
            None,
            Some("Read".to_owned()),
            None,
        ))
        .unwrap()
        .expect_err("the read failed");
    assert_eq!(hits.load(Ordering::SeqCst), 4);
    assert_eq!(error.commit_outcome(), None);
}

/// A commit is sent once, and a failure with no outcome the server vouched
/// for is `indeterminate`: a 408, a 5xx with no outcome, or a connection
/// that closed after the request was sent (`defra.txn.commit_outcome.no_resend`,
/// `defra.txn.commit_outcome.indeterminate`).
#[test]
fn a_commit_with_no_readable_answer_is_sent_once_and_indeterminate() {
    let indeterminate = Some(defra_core::CommitOutcome::Indeterminate);
    for (answer, outcome, sent, text) in [
        (
            reply("408 Request Timeout", ""),
            indeterminate,
            1,
            "server returned error: HTTP 408 Request Timeout:",
        ),
        (
            reply("500 Internal Server Error", ""),
            indeterminate,
            1,
            "server returned error: HTTP 500 Internal Server Error:",
        ),
        (
            reply("500 Internal Server Error", r#"{"error":"boom"}"#),
            indeterminate,
            1,
            "server returned error: boom",
        ),
        (
            reply("502 Bad Gateway", r#"{"error":"upstream"}"#),
            indeterminate,
            1,
            "server returned error: upstream",
        ),
        (
            reply(
                "500 Internal Server Error",
                r#"{"error":"refused","outcome":"aborted"}"#,
            ),
            Some(defra_core::CommitOutcome::NotCommitted),
            1,
            "server returned error: refused",
        ),
        (
            reply("400 Bad Request", r#"{"error":"bad"}"#),
            None,
            1,
            "server returned error: bad",
        ),
        (
            reply("503 Service Unavailable", r#"{"error":"busy"}"#),
            None,
            1,
            "server returned error: busy",
        ),
        (
            reply(
                "503 Service Unavailable",
                r#"{"error":"node is shutting down","outcome":"indeterminate"}"#,
            ),
            indeterminate,
            1,
            "server returned error: node is shutting down",
        ),
        (None, indeterminate, 1, "HTTP request failed:"),
    ] {
        let (url, hits) = canned_server(answer.clone());
        let edge = edge::testing::edge();
        let client = HttpClient::new(&url, &edge).unwrap();
        let error = edge
            .block_on(client.tx_commit("123"))
            .unwrap()
            .expect_err("the commit failed");
        let label = format!("{answer:?}: {error}");
        assert_eq!(hits.load(Ordering::SeqCst), sent, "{label}");
        assert_eq!(error.commit_outcome(), outcome, "{label}");
        assert!(error.to_string().starts_with(text), "{label}");
    }
}

/// A read keeps its retries and says nothing about a commit.
#[test]
fn a_read_is_resent_after_a_server_error_and_has_no_outcome() {
    let (url, hits) = canned_server(reply("500 Internal Server Error", r#"{"error":"boom"}"#));
    let edge = edge::testing::edge();
    let client = HttpClient::new(&url, &edge).unwrap();
    let error = edge
        .block_on(client.schema())
        .unwrap()
        .expect_err("the read failed");
    assert_eq!(hits.load(Ordering::SeqCst), 4);
    assert_eq!(error.commit_outcome(), None);
}

/// A GraphQL read, a plain read, a statement in an open transaction, a
/// transaction begin and a discard commit nothing: a server error, a lost
/// answer or the `indeterminate` 503 of a node that stops says nothing about
/// a commit, so none carries an outcome
/// (`defra.txn.commit_outcome.indeterminate`).
#[test]
fn a_request_that_commits_nothing_has_no_outcome() {
    for answer in [
        reply("500 Internal Server Error", r#"{"error":"boom"}"#),
        reply(
            "503 Service Unavailable",
            r#"{"error":"node is shutting down","outcome":"indeterminate"}"#,
        ),
        None,
    ] {
        let (url, _) = canned_server(answer.clone());
        let edge = edge::testing::edge();
        let client = HttpClient::new(&url, &edge).unwrap();
        let schema = edge
            .block_on(client.schema())
            .unwrap()
            .expect_err("the read failed");
        assert_eq!(schema.commit_outcome(), None, "{answer:?}: {schema}");
        let read = edge
            .block_on(client.graphql("query { User { name } }", None, None, None))
            .unwrap()
            .expect_err("the read failed");
        assert_eq!(read.commit_outcome(), None, "{answer:?}: {read}");
        let statement = edge
            .block_on(client.graphql(
                "mutation { add_User(input: {}) { _docID } }",
                None,
                None,
                Some("123".to_owned()),
            ))
            .unwrap()
            .expect_err("the statement failed");
        assert_eq!(statement.commit_outcome(), None, "{answer:?}: {statement}");
        let begin = edge
            .block_on(client.tx_begin(false))
            .unwrap()
            .expect_err("the begin failed");
        assert_eq!(begin.commit_outcome(), None, "{answer:?}: {begin}");
        let discard = edge
            .block_on(client.tx_discard("123"))
            .unwrap()
            .expect_err("the discard failed");
        assert_eq!(discard.commit_outcome(), None, "{answer:?}: {discard}");
    }
}

/// A 200 whose body is cut off: its headers promise more than the server
/// sends before it closes the connection.
fn cut_off_reply() -> Option<String> {
    cut_off("200 OK")
}

/// An answer with `status` whose body is cut off, as [`cut_off_reply`].
fn cut_off(status: &str) -> Option<String> {
    Some(format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{{\"error\":"
    ))
}

/// An error answer whose body is cut off after a commit was sent is a lost
/// answer: `indeterminate` with its status kept, and sent once, a 503's
/// included. A request that commits nothing has no outcome for it
/// (`defra.txn.commit_outcome.indeterminate`).
#[test]
fn a_commit_whose_error_body_is_cut_off_is_indeterminate() {
    for status in ["503 Service Unavailable", "409 Conflict"] {
        let (url, hits) = canned_server(cut_off(status));
        let edge = edge::testing::edge();
        let client = HttpClient::new(&url, &edge).unwrap();
        let error = edge
            .block_on(client.tx_commit("123"))
            .unwrap()
            .expect_err("the commit failed");
        let label = format!("{status}: {error}");
        assert_eq!(hits.swap(0, Ordering::SeqCst), 1, "{label}");
        assert_eq!(
            error.commit_outcome(),
            Some(defra_core::CommitOutcome::Indeterminate),
            "{label}"
        );
        let text = format!("server returned error: HTTP {status}: [failed to read body:");
        assert!(error.to_string().starts_with(&text), "{label}");
        let begin = edge
            .block_on(client.tx_begin(false))
            .unwrap()
            .expect_err("the begin failed");
        assert_eq!(begin.commit_outcome(), None, "{status}: {begin}");
    }
}

/// A request that commits and whose success answer is cut off mid-body may
/// have committed, so it is `indeterminate`, and it is sent once, on every
/// path that reads a body: a GraphQL mutation, a document write, a JSON
/// answer, a text answer and a schema. A request that commits nothing has
/// no outcome for the same answer, and a body that arrives whole but does
/// not decode says nothing of the commit
/// (`defra.txn.commit_outcome.indeterminate`).
#[test]
fn a_committing_answer_cut_off_mid_body_is_indeterminate() {
    let indeterminate = Some(defra_core::CommitOutcome::Indeterminate);
    let mutation = "mutation { add_User(input: {}) { _docID } }";
    let doc = [serde_json::json!({"name": "Ann"})];
    let options = query::documents::AddOptions::default();
    let sdl = "type User { name: String }";
    for (answer, commits) in [
        (cut_off_reply(), indeterminate),
        (reply("200 OK", "{"), None),
    ] {
        let (url, hits) = canned_server(answer.clone());
        let edge = edge::testing::edge();
        let client = HttpClient::new(&url, &edge).unwrap();
        // Runs one call, which must fail after one request with `outcome`.
        macro_rules! fails_with {
            ($label:literal, $call:expr, $outcome:expr) => {{
                let error = edge.block_on($call).unwrap().map(drop).expect_err($label);
                let label = format!("{answer:?}: {}: {error}", $label);
                assert_eq!(hits.swap(0, Ordering::SeqCst), 1, "{label}");
                assert_eq!(error.commit_outcome(), $outcome, "{label}");
            }};
        }
        fails_with!(
            "a mutation",
            client.graphql(mutation, None, None, None),
            commits
        );
        fails_with!(
            "a document write",
            client.add_docs(None, "User", &doc, &options),
            commits
        );
        fails_with!(
            "a JSON answer",
            client.nac_add_relationship("admin", "actor"),
            commits
        );
        fails_with!("a text answer", client.nac_disable(), commits);
        fails_with!("a schema", client.schema_add(sdl, None), commits);
        fails_with!(
            "a query",
            client.graphql("query { User { name } }", None, None, None),
            None
        );
        fails_with!(
            "a statement",
            client.graphql(mutation, None, None, Some("123".to_owned())),
            None
        );
        fails_with!(
            "a document write in a transaction",
            client.add_docs(Some("123"), "User", &doc, &options),
            None
        );
        fails_with!("a read", client.index_list(Some("User")), None);
        fails_with!("a begin", client.tx_begin(false), None);
    }
}

/// A commit the client could not build never reached the server, so it did
/// not commit and is not `indeterminate`.
#[test]
fn a_commit_that_never_left_the_client_has_no_outcome() {
    let (url, hits) = canned_server(reply("200 OK", "{}"));
    let edge = edge::testing::edge();
    let client = HttpClient::new(&url, &edge)
        .unwrap()
        .with_auth_token(Some("bad\ntoken".to_owned()));
    let error = edge
        .block_on(client.tx_commit("123"))
        .unwrap()
        .expect_err("the commit failed");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "{error}");
    assert_eq!(error.commit_outcome(), None, "{error}");
}

/// A GraphQL mutation's errors carry the commit outcome the server put in
/// `extensions.outcome`, `indeterminate` winning over `aborted`. A query and
/// a statement in an open transaction commit nothing, so their errors carry
/// none (`defra.txn.commit_outcome.cli_exit`).
#[test]
fn a_graphql_error_keeps_its_commit_outcome() {
    let mutation = "mutation { add_User(input: {}) { _docID } }";
    let failed =
        |outcome: &str| serde_json::json!({"message": outcome, "extensions": {"outcome": outcome}});
    for (errors, outcome) in [
        (
            serde_json::json!([failed("indeterminate")]),
            Some(defra_core::CommitOutcome::Indeterminate),
        ),
        (
            serde_json::json!([failed("aborted")]),
            Some(defra_core::CommitOutcome::NotCommitted),
        ),
        (
            serde_json::json!([failed("aborted"), failed("indeterminate")]),
            Some(defra_core::CommitOutcome::Indeterminate),
        ),
        (serde_json::json!([{"message": "plain"}]), None),
    ] {
        let body = serde_json::json!({"data": null, "errors": errors}).to_string();
        let (url, _) = canned_server(reply("200 OK", &body));
        let edge = edge::testing::edge();
        let client = HttpClient::new(&url, &edge).unwrap();
        for (label, request, txn, expected) in [
            ("a mutation", mutation, None, outcome),
            ("a query", "query { User { name } }", None, None),
            ("a statement", mutation, Some("123".to_owned()), None),
        ] {
            let response = edge
                .block_on(client.graphql(request, None, None, txn))
                .unwrap()
                .expect("the request was answered");
            let error = response.error().expect("the response has errors");
            assert_eq!(error.commit_outcome(), expected, "{label}: {body}");
        }
    }
}
