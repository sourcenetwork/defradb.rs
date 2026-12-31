//! A backup import the node refuses while the client is still sending the
//! file answers it, and the client reads the answer: the node reads and drops
//! what is left of the upload instead of resetting the connection under it,
//! and still cuts off an upload that never ends
//! (`defra.backup.car.import.refusal`).

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use defra_http::{MockClient, MockQueryExecutor, Server, ServerConfig};

/// Longer than any upload below takes over loopback.
const BOUND: Duration = Duration::from_secs(120);

/// How many times a refused upload is sent: the reset this guards against
/// depends on how the node's close and the client's writes interleave, so one
/// run proves little.
const RUNS: usize = 20;

/// The size of one write, as the CLI sends a file.
const PIECE: usize = 1 << 20;

/// The server's cap: every upload below declares more, so the node refuses
/// it before reading a byte.
const CAP: u64 = 1024;

/// What a client saw of one upload.
struct Seen {
    /// The pieces the node took before a write failed, or all of them.
    sent: usize,
    /// Whether a write failed: the node closed the connection.
    cut_off: bool,
    /// The response's status line and body, if the client could read them.
    answer: Option<(u16, String)>,
}

/// Sends a POST to `path` that declares `declared` bytes, as `pieces` writes
/// of one mebibyte without reading anything until it has written them all,
/// then reads the answer on HTTP/`http`. With `expect`, the head carries that `Expect`
/// header. A write that fails because the node closed the connection ends the
/// upload as cut off; one that fails any other way, a timeout included, fails
/// the test.
fn upload(
    address: SocketAddr,
    path: &str,
    http: &str,
    expect: Option<&str>,
    declared: u64,
    pieces: usize,
) -> Seen {
    let mut stream = TcpStream::connect(address).expect("the node accepts");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let expect = expect.map_or_else(String::new, |value| format!("Expect: {value}\r\n"));
    let head = format!(
        "POST {path} HTTP/{http}\r\nHost: {address}\r\n\
         Content-Type: application/octet-stream\r\n{expect}\
         Content-Length: {declared}\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).expect("the head is sent");
    let piece = vec![0u8; PIECE];
    let mut sent = 0;
    let mut cut_off = false;
    while sent < pieces {
        match stream.write_all(&piece) {
            Ok(()) => sent += 1,
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::BrokenPipe
                        | ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionAborted
                ) =>
            {
                cut_off = true;
                break;
            }
            Err(error) => panic!("a write failed without the node closing the connection: {error}"),
        }
    }
    Seen {
        sent,
        cut_off,
        answer: read_answer(&mut stream),
    }
}

/// The status and body of the one response on `stream`, or `None` when the
/// connection gave none.
fn read_answer(stream: &mut TcpStream) -> Option<(u16, String)> {
    let mut seen = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = seen.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&seen[..end]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())?;
            if seen.len() >= end + 4 + length {
                let status = head.split_whitespace().nth(1)?.parse().ok()?;
                let body = String::from_utf8_lossy(&seen[end + 4..end + 4 + length]).into_owned();
                return Some((status, body));
            }
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(read) => seen.extend_from_slice(&chunk[..read]),
        }
    }
}

/// A node on a loopback port that caps a backup import at `CAP` bytes, and
/// the task that serves it.
fn serve(edge: &edge::Edge) -> (SocketAddr, edge::Task<defra_http::Result<()>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = Server::with_config(
        MockQueryExecutor::new(),
        ServerConfig {
            max_backup_size: CAP,
            ..ServerConfig::default()
        },
        edge.clone(),
    )
    .with_client_arc(Arc::new(MockClient::new().without_document_acp()));
    (address, edge.spawn(server.serve_on(listener)))
}

const IMPORT: &str = "/api/v0/backup/import";
const EXPORT: &str = "/api/v0/backup/export";

/// What each route says when it refuses.
const REFUSALS: [(&str, &str); 2] = [
    (IMPORT, "backup is larger than max_backup_size: 1024 bytes"),
    (EXPORT, "an export request is larger than"),
];

#[test]
#[mantra_macros::req_test("defra.backup.car.import.refusal")]
fn a_refused_upload_is_answered_to_a_client_that_sends_the_whole_file() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (address, server) = serve(&edge);
        let declared = (16 * PIECE) as u64;
        for (path, reason) in REFUSALS {
            for run in 0..RUNS {
                let seen = nuclei::time::timeout(
                    BOUND,
                    edge.spawn_blocking(move || upload(address, path, "1.1", None, declared, 16)),
                )
                .await
                .expect("the upload ends")
                .expect("the client runs");
                assert!(
                    !seen.cut_off,
                    "{path} run {run}: the node closed the connection after {} of 16 MiB",
                    seen.sent
                );
                let (status, body) = seen
                    .answer
                    .unwrap_or_else(|| panic!("{path} run {run}: the client read no answer"));
                assert_eq!(status, 413, "{path} run {run}");
                assert!(body.contains(reason), "{path} run {run}: {body}");
            }
        }
        server.abort();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.refusal")]
fn a_refused_upload_that_never_ends_is_cut_off() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (address, server) = serve(&edge);
        // More than the node reads after an answer, from a client that keeps
        // sending: the node closes the connection once its bound passes.
        let pieces = 1024;
        let seen = nuclei::time::timeout(
            BOUND,
            edge.spawn_blocking(move || upload(address, IMPORT, "1.1", None, 1 << 40, pieces)),
        )
        .await
        .expect("the upload ends")
        .expect("the client runs");
        assert!(
            seen.sent > 16,
            "the node closed the connection after {} MiB, before it read what a refused upload sends",
            seen.sent
        );
        assert!(
            seen.cut_off,
            "the node was still reading after {} MiB of an endless upload",
            seen.sent
        );
        server.abort();
    })
    .unwrap();
}

/// A client that holds its body back until the node says to send it is
/// refused outright: the node does not ask for the file it is refusing.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.refusal")]
fn a_refused_upload_held_back_by_the_client_is_not_asked_for() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (address, server) = serve(&edge);
        let seen = nuclei::time::timeout(
            BOUND,
            edge.spawn_blocking(move || {
                upload(address, IMPORT, "1.1", Some("100-continue"), 1 << 30, 0)
            }),
        )
        .await
        .expect("the request ends")
        .expect("the client runs");
        let (status, body) = seen.answer.expect("the client read the refusal, not a 100");
        assert_eq!(status, 413);
        assert!(body.contains("backup is larger than max_backup_size: 1024 bytes"));
        server.abort();
    })
    .unwrap();
}

/// Only `100-continue` holds a body back: a client that sends another
/// `Expect` value sends its file at once, and a refusal that leaves it unread
/// is answered like any other, to a client that sends the whole file.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.refusal")]
fn a_refused_upload_with_another_expectation_is_answered_to_a_client_that_sends_the_whole_file() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (address, server) = serve(&edge);
        let declared = (16 * PIECE) as u64;
        for run in 0..RUNS {
            let seen = nuclei::time::timeout(
                BOUND,
                edge.spawn_blocking(move || {
                    upload(address, IMPORT, "1.1", Some("x"), declared, 16)
                }),
            )
            .await
            .expect("the upload ends")
            .expect("the client runs");
            assert!(
                !seen.cut_off,
                "run {run}: the node closed the connection after {} of 16 MiB",
                seen.sent
            );
            let (status, _) = seen
                .answer
                .unwrap_or_else(|| panic!("run {run}: the client read no answer"));
            assert_eq!(status, 413, "run {run}");
        }
        server.abort();
    })
    .unwrap();
}

/// `100-continue` in any case holds the body back.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.refusal")]
fn a_hundred_continue_in_any_case_holds_the_body_back() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (address, server) = serve(&edge);
        let seen = nuclei::time::timeout(
            BOUND,
            edge.spawn_blocking(move || {
                upload(address, IMPORT, "1.1", Some("100-CONTINUE"), 1 << 30, 0)
            }),
        )
        .await
        .expect("the request ends")
        .expect("the client runs");
        let (status, _) = seen.answer.expect("the client read the refusal, not a 100");
        assert_eq!(status, 413);
        server.abort();
    })
    .unwrap();
}

/// hyper holds a body back for `Expect: 100-continue` on HTTP/1.1 and later
/// only: an HTTP/1.0 client that sends it sends its file at once, and a
/// refusal that leaves it unread is answered like any other, to a client that
/// sends the whole file.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.refusal")]
fn a_refused_http_1_0_upload_with_a_hundred_continue_is_answered_to_a_client_that_sends_the_whole_file(
) {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (address, server) = serve(&edge);
        let declared = (16 * PIECE) as u64;
        for run in 0..RUNS {
            let seen = nuclei::time::timeout(
                BOUND,
                edge.spawn_blocking(move || {
                    upload(address, IMPORT, "1.0", Some("100-continue"), declared, 16)
                }),
            )
            .await
            .expect("the upload ends")
            .expect("the client runs");
            assert!(
                !seen.cut_off,
                "run {run}: the node closed the connection after {} of 16 MiB",
                seen.sent
            );
            let (status, _) = seen
                .answer
                .unwrap_or_else(|| panic!("run {run}: the client read no answer"));
            assert_eq!(status, 413, "run {run}");
        }
        server.abort();
    })
    .unwrap();
}

/// An import over the cap is refused from its declared length, so the
/// refusal is written at once, not after the upload is read: a client that
/// has sent one piece of the sixteen it declared, and no more, reads the
/// answer.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.refusal")]
fn a_refused_import_is_answered_before_the_upload_ends() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (address, server) = serve(&edge);
        let declared = (16 * PIECE) as u64;
        let seen = nuclei::time::timeout(
            BOUND,
            edge.spawn_blocking(move || upload(address, IMPORT, "1.1", None, declared, 1)),
        )
        .await
        .expect("the request ends")
        .expect("the client runs");
        let (status, body) = seen
            .answer
            .expect("the node did not answer before the upload ended");
        assert_eq!(status, 413);
        assert!(body.contains(REFUSALS[0].1), "{body}");
        server.abort();
    })
    .unwrap();
}
