//! `defradb client document get` reads a Blob as `{hash size bytes}`, and
//! leaves out bytes over the cap (`defra.blob.read`).

use crate::common;

use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use tempfile::TempDir;

/// The node's default cap on the value bytes one `bytes` answer carries.
const CAP: usize = 1_048_576;

/// A child process killed when the test lets go of it.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn defradb() -> Command {
    Command::new(env!("CARGO_BIN_EXE_defradb"))
}

/// Starts a node and returns it with its HTTP address.
fn node(root: &TempDir) -> (Running, String) {
    let (log, output) = common::NodeLog::create(root.path().join("node.log"));
    let child = defradb()
        .args([
            "start",
            "--no-keyring",
            "--no-telemetry",
            "--no-p2p",
            "--store",
            "memory",
            "--url",
            common::ANY_PORT,
            "--rootdir",
        ])
        .arg(root.path().join("node"))
        .args(common::LOG_FLAGS)
        .env("RUST_LOG", "info")
        .stdout(output.try_clone().expect("log pipe"))
        .stderr(output)
        .spawn()
        .expect("start the node");
    let address = log.http_address(Duration::from_secs(30));
    (Running(child), format!("http://{address}"))
}

/// Runs `defradb client <args>` against the node at `url` and answers the
/// whole output, failing the test when the command fails.
fn client(root: &TempDir, url: &str, args: &[&str]) -> Output {
    // A root of its own, so the developer's config in $HOME is never read.
    let output = defradb()
        .arg("--rootdir")
        .arg(root.path().join("client"))
        .args(["client", "--no-keyring", "--url", url])
        .args(args)
        .output()
        .expect("run the client");
    assert!(
        output.status.success(),
        "defradb client {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("utf-8 output")
}

fn added_id(output: &Output) -> String {
    let ids: Vec<String> = serde_json::from_str(&stdout(output)).expect("a JSON list of IDs");
    ids.into_iter().next().expect("the document's ID")
}

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn document_get_prints_a_blob_and_leaves_out_bytes_over_the_cap() {
    let root = TempDir::new().expect("temporary rootdir");
    let (_node, url) = node(&root);
    client(
        &root,
        &url,
        &[
            "collection",
            "add",
            "type Recording { title: String audio: Blob }",
        ],
    );
    let small = added_id(&client(
        &root,
        &url,
        &[
            "document",
            "add",
            "--collection-name",
            "Recording",
            r#"{"title": "talk", "audio": "aGVsbG8="}"#,
        ],
    ));

    let read = client(
        &root,
        &url,
        &["document", "get", "--collection-name", "Recording", &small],
    );
    let document: serde_json::Value =
        serde_json::from_str(&stdout(&read)).expect("a JSON document");
    assert_eq!(document["title"], "talk");
    assert_eq!(document["audio"]["size"], 5);
    assert_eq!(document["audio"]["bytes"], "aGVsbG8=");
    assert!(
        document["audio"]["hash"].is_string(),
        "a string hash: {}",
        document["audio"]["hash"]
    );

    let over = root.path().join("big.json");
    let big = serde_json::json!({ "title": "big", "audio": STANDARD.encode(vec![7u8; CAP + 1]) });
    std::fs::write(&over, serde_json::to_string(&big).expect("big document"))
        .expect("write the big document");
    let big = added_id(&client(
        &root,
        &url,
        &[
            "document",
            "add",
            "--collection-name",
            "Recording",
            "--file",
            path(&over),
        ],
    ));
    let read = client(
        &root,
        &url,
        &["document", "get", "--collection-name", "Recording", &big],
    );
    let document: serde_json::Value =
        serde_json::from_str(&stdout(&read)).expect("a JSON document");
    assert_eq!(document["title"], "big");
    assert_eq!(document["audio"]["size"], (CAP + 1) as u64);
    assert!(
        document["audio"]["hash"].is_string(),
        "a string hash: {}",
        document["audio"]["hash"]
    );
    assert!(
        document["audio"].get("bytes").is_none(),
        "bytes left out: {}",
        document["audio"]
    );
    let stderr = String::from_utf8_lossy(&read.stderr);
    assert!(
        stderr.contains("bytes response size exceeds the cap"),
        "stderr: {stderr}"
    );
}

fn path(path: &Path) -> &str {
    path.to_str().expect("a utf-8 path")
}
