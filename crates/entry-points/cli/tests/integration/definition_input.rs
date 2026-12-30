use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

// Capture the actual JSON sent by the binary, not just its parsed arguments.
fn answer(mut socket: TcpStream) -> Value {
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(&socket);
    let mut length = None;
    for line in reader.by_ref().lines() {
        let line = line.unwrap();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<u64>().unwrap());
            }
        }
    }
    let body = serde_json::from_reader(reader.take(length.unwrap())).unwrap();
    let reply = r#"{"lensId":"stored"}"#;
    write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",reply.len()).unwrap();
    body
}

fn request(args: &[&str], input: Option<&str>) -> Option<Value> {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("-"),
        r#"{"Lenses":[{"Path":"from-file"}]}"#,
    )
    .unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_defradb"))
        .current_dir(root.path())
        .arg("--rootdir")
        .arg(root.path())
        .args([
            "--no-keyring",
            "--no-telemetry",
            "--url",
            &server.local_addr().unwrap().to_string(),
            "client",
        ])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Leave the pipe open for conflicting dash arguments: the binary must
    // refuse them without trying to read any bytes.
    if let Some(input) = input {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut body = None;
    while child.try_wait().unwrap().is_none() {
        match server.accept() {
            Ok((stream, _)) => {
                assert!(body.is_none(), "duplicate request: {args:?}");
                body = Some(answer(stream));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    panic!("command did not finish: {args:?}");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("accept: {e}"),
        }
    }
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if input.is_none() {
        assert!(!output.status.success());
        assert!(
            stderr.contains("patch and migration cannot both read stdin"),
            "{stderr}"
        );
        assert!(body.is_none());
    } else {
        assert!(output.status.success(), "{args:?}: {stderr}");
        assert!(body.is_some(), "no request: {args:?}");
    }
    body
}

#[test]
#[mantra_macros::req_test("defra.cli.definition_input")]
fn a_positional_dash_reads_one_definition_from_stdin() {
    let patch = "[ {\"op\": \"remove\", \"path\": \"/Book\"} ]\n";
    let lens = r#"{"Lenses":[{"Path":"pipe"}]}"#;
    for (inline, piped, bytes) in [
        (
            vec!["collection", "patch", patch],
            vec!["collection", "patch", "-"],
            patch,
        ),
        (
            vec!["collection", "patch", patch, lens],
            vec!["collection", "patch", patch, "-"],
            lens,
        ),
        (vec!["lens", "add", lens], vec!["lens", "add", "-"], lens),
        (
            vec!["lens", "set", "v1", "v2", lens],
            vec!["lens", "set", "v1", "v2", "-"],
            lens,
        ),
    ] {
        assert_eq!(
            request(&piped, Some(bytes)),
            request(&inline, Some("")),
            "{piped:?}"
        );
    }
    let file = json!({"Lenses":[{"Path":"from-file"}]});
    assert_eq!(
        request(
            &["collection", "patch", "-", "--lens-file", "-"],
            Some(patch)
        ),
        Some(json!({"Patch":patch, "Migration":file}))
    );
    assert_eq!(
        request(&["lens", "add", "--file", "-"], Some("")),
        Some(json!({"lens":file}))
    );
    assert_eq!(request(&["collection", "patch", "-", "-"], None), None);
}
