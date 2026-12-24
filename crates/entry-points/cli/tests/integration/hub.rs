//! `defradb hub` runs a pinc hub that CLI nodes naming it in `--pinc-hubs`
//! replicate a subscribed collection through.

use crate::common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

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

/// Starts an open hub on a loopback port the OS picks and returns it with
/// the address it prints.
fn hub(root: &TempDir) -> (Running, String) {
    let mut child = defradb()
        .args([
            "hub",
            "--bind",
            "127.0.0.1:0",
            "--open",
            "--no-telemetry",
            "--rootdir",
        ])
        .arg(root.path().join("hub"))
        .args(common::LOG_FLAGS)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the hub");
    let mut line = String::new();
    BufReader::new(child.stdout.take().expect("hub stdout"))
        .read_line(&mut line)
        .expect("read the hub address");
    (Running(child), line.trim().to_owned())
}

/// Starts a node naming `hub` and returns it with its HTTP address.
fn node(root: &TempDir, name: &str, hub: &str) -> (Running, String, common::NodeLog) {
    let (log, output) = common::NodeLog::create(root.path().join(format!("{name}.log")));
    let mut command = defradb();
    command
        .args([
            "start",
            "--no-keyring",
            "--no-telemetry",
            "--store",
            "memory",
            "--url",
            common::ANY_PORT,
            "--pinc-bind-addr",
            "127.0.0.1",
            // Two nodes run on this host, and 9171 holds one.
            "--pinc-bind-port",
            "0",
            "--pinc-hubs",
            hub,
            "--rootdir",
        ])
        .arg(root.path().join(name))
        .args(common::LOG_FLAGS)
        .env("RUST_LOG", "info")
        .stdout(output.try_clone().expect("log pipe"))
        .stderr(output);
    let child = command.spawn().expect("start the node");
    drop(command);
    let address = log.http_address(Duration::from_secs(30));
    (Running(child), address, log)
}

/// Runs `defradb client <args>` against the node at `url` and returns its
/// standard output, failing the test when the command fails.
fn client(root: &TempDir, url: &str, args: &[&str]) -> String {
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
    String::from_utf8(output.stdout).expect("utf-8 output")
}

#[test]
#[mantra_macros::req_test("defra.cli.hub")]
#[mantra_macros::req_test("defra.cli.pinc")]
fn nodes_replicate_a_subscribed_collection_through_a_cli_hub() {
    let root = TempDir::new().expect("temporary rootdir");
    let (_hub, hub) = hub(&root);
    assert!(hub.contains("@127.0.0.1:"), "a hub address: {hub}");
    let (_a, a, _a_log) = node(&root, "a", &hub);
    let (_b, b, _b_log) = node(&root, "b", &hub);

    for url in [&a, &b] {
        client(
            &root,
            url,
            &["collection", "add", "type User { name: String }"],
        );
    }
    let info: Vec<String> =
        serde_json::from_str(&client(&root, &a, &["p2p", "info"])).expect("p2p info is a list");
    client(&root, &b, &["p2p", "connect", &info[0]]);
    for url in [&a, &b] {
        client(&root, url, &["p2p", "collection", "add", "User"]);
    }
    client(
        &root,
        &a,
        &[
            "query",
            r#"mutation { add_User(input: {name: "through the hub"}) { _docID } }"#,
        ],
    );

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if client(&root, &b, &["query", "query { User { name } }"]).contains("through the hub") {
            break;
        }
        assert!(Instant::now() < deadline, "the document never reached b");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Runs `defradb hub <args>` on a fresh rootdir, which must fail within 30 s
/// before it prints an address, and returns its standard error. A hub that
/// starts instead is killed at the deadline and fails the test.
fn hub_refused(args: &[&str]) -> String {
    let root = TempDir::new().expect("temporary rootdir");
    let child = defradb()
        .args([
            "hub",
            "--bind",
            "127.0.0.1:0",
            "--no-telemetry",
            "--rootdir",
        ])
        .arg(root.path())
        .args(args)
        .args(common::LOG_FLAGS)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run the hub");
    let pid = child.id().to_string();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(child.wait_with_output());
    });
    let output = match done_rx.recv_timeout(Duration::from_secs(30)) {
        Ok(output) => output.expect("wait for the hub"),
        Err(_) => {
            let _ = Command::new("kill").arg(&pid).status();
            panic!("defradb hub {args:?} started and ran past the deadline");
        }
    };
    assert!(!output.status.success(), "defradb hub {args:?} started");
    assert!(
        output.stdout.is_empty(),
        "defradb hub {args:?} printed an address"
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
#[mantra_macros::req_test("defra.cli.hub.members")]
fn a_hub_member_that_is_not_a_peer_id_fails_the_start() {
    let stderr = hub_refused(&["--member", "not-a-peer-id"]);
    assert!(
        stderr.contains(
            "Error: P2P error: invalid configuration: invalid pinc hub member not-a-peer-id: \
             a node id is 64 lowercase hex characters"
        ),
        "stderr: {stderr}"
    );
}

#[test]
#[mantra_macros::req_test("defra.cli.hub.members")]
fn an_open_hub_takes_no_member() {
    let member = "ab".repeat(32);
    let stderr = hub_refused(&["--open", "--member", &member]);
    assert!(
        stderr.contains("the argument '--open' cannot be used with '--member <PEER_ID>'"),
        "stderr: {stderr}"
    );
}

#[test]
#[mantra_macros::req_test("defra.cli.hub.tcp")]
fn a_tcp_listener_prints_its_ticket_and_turns_on_the_relay() {
    let root = TempDir::new().expect("temporary rootdir");
    let member = "ab".repeat(32);
    let (child, stdout, logs) = hub_carriers(&root, &member, 2, &["--tcp", "127.0.0.1:0"]);
    let _child = child;
    assert_eq!(stdout.len(), 2, "the hub printed {stdout:#?}");
    let (_, udp) = stdout[0]
        .split_once('@')
        .expect("a hub address: {stdout:?}");
    let (id, carrier) = stdout[1]
        .split_once("@tcp://")
        .unwrap_or_else(|| panic!("a `tcp://` carrier line: {:?}", stdout[1]));
    assert_eq!(Some(id), stdout[0].split_once('@').map(|(id, _)| id));
    let carrier: std::net::SocketAddr = carrier.parse().expect("a carrier address");
    let udp: std::net::SocketAddr = udp.parse().expect("a hub address");
    assert_ne!(carrier, udp, "the carrier names its own listener");
    let plain: Vec<String> = logs.iter().map(|line| plain(line)).collect();
    assert!(
        plain.iter().any(|line| line.contains(
            "--tcp names TCP carriers, which need pinc's relay role: running with --relay"
        )),
        "the hub logged no relay implication: {plain:#?}"
    );
    assert!(
        plain
            .iter()
            .any(|line| line.contains("pinc hub running") && line.contains("relay=true")),
        "the hub did not log the relay role: {plain:#?}"
    );
}

/// Starts a closed hub listing `member` with `args`, and returns it with the
/// `lines` lines it printed on standard output and the stderr lines it logged
/// up to its `pinc hub running` line. A hub that printed fewer is answered
/// with what it printed, so the caller's assertion names the missing line
/// rather than blocking on a pipe that will never close.
fn hub_carriers(
    root: &TempDir,
    member: &str,
    lines: usize,
    args: &[&str],
) -> (Running, Vec<String>, Vec<String>) {
    // Owned at once, so a readiness timeout below still kills and reaps it.
    let mut hub = Running(
        defradb()
            .args([
                "hub",
                "--bind",
                "127.0.0.1:0",
                "--no-telemetry",
                "--member",
                member,
            ])
            .args(args)
            .arg("--rootdir")
            .arg(root.path())
            .args(common::LOG_FLAGS)
            // The INFO lines the test waits for survive an inherited
            // `RUST_LOG` or `DEFRA_LOG_LEVEL`.
            .env("DEFRA_LOG_LEVEL", "info")
            .env_remove("RUST_LOG")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the hub"),
    );
    let stderr = hub.0.stderr.take().expect("hub stderr");
    let (lines_tx, lines_rx) = std::sync::mpsc::channel();
    // Drained to its end, so the hub never blocks on a full pipe.
    std::thread::spawn(move || {
        let mut lines = Some(Vec::new());
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let Some(logged) = lines.as_mut() else {
                continue;
            };
            let running = line.contains("pinc hub running");
            logged.push(line);
            if running {
                let _ = lines_tx.send(lines.take());
            }
        }
    });
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let stdout = hub.0.stdout.take().expect("hub stdout");
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if stdout_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut printed = Vec::with_capacity(lines);
    while printed.len() < lines {
        match stdout_rx.recv_timeout(Duration::from_secs(15)) {
            Ok(line) => printed.push(line),
            Err(_) => break,
        }
    }
    let logged = lines_rx
        .recv_timeout(Duration::from_secs(30))
        .ok()
        .flatten()
        .expect("the hub logs `pinc hub running` within 30 s");
    (hub, printed, logged)
}

/// What a hub logs, before `pinc hub running`, when it serves its counters.
const DIAGNOSTICS_LINE: &str = "Providing hub diagnostics at ";

/// Starts a closed hub listing `member` with `args`, and returns it with
/// the stderr lines it logged up to its `pinc hub running` line, read on a
/// thread under a 30 s deadline.
fn hub_started(root: &TempDir, member: &str, args: &[&str]) -> (Running, Vec<String>) {
    // Owned at once, so a readiness timeout below still kills and reaps it.
    let mut hub = Running(
        defradb()
            .args([
                "hub",
                "--bind",
                "127.0.0.1:0",
                "--no-telemetry",
                "--member",
                member,
            ])
            .args(args)
            .arg("--rootdir")
            .arg(root.path())
            .args(common::LOG_FLAGS)
            // The INFO lines the test waits for survive an inherited
            // `RUST_LOG` or `DEFRA_LOG_LEVEL`.
            .env("DEFRA_LOG_LEVEL", "info")
            .env_remove("RUST_LOG")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the hub"),
    );
    let stderr = hub.0.stderr.take().expect("hub stderr");
    let (lines_tx, lines_rx) = std::sync::mpsc::channel();
    // Drained to its end, so the hub never blocks on a full pipe.
    std::thread::spawn(move || {
        let mut lines = Some(Vec::new());
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let Some(logged) = lines.as_mut() else {
                continue;
            };
            let running = line.contains("pinc hub running");
            logged.push(line);
            if running {
                let _ = lines_tx.send(lines.take());
            }
        }
    });
    let lines = lines_rx
        .recv_timeout(Duration::from_secs(30))
        .ok()
        .flatten()
        .expect("the hub logs `pinc hub running` within 30 s");
    (hub, lines)
}

/// Sends `request` to `address` over HTTP/1.1 and returns the whole answer.
fn http(address: &str, request: &str) -> String {
    let mut stream = TcpStream::connect(address).expect("reach the diagnostics");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("set a read deadline");
    stream
        .write_all(request.as_bytes())
        .expect("send the request");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).expect("read the answer");
    answer
}

#[test]
#[mantra_macros::req_test("defra.cli.hub.diagnostics")]
fn a_hub_serves_no_diagnostics_unless_asked() {
    let root = TempDir::new().expect("temporary rootdir");
    let (_hub, lines) = hub_started(&root, &"ab".repeat(32), &[]);
    assert!(
        !lines.iter().any(|line| line.contains(DIAGNOSTICS_LINE)),
        "the hub served diagnostics unasked: {lines:#?}"
    );
}

#[test]
#[mantra_macros::req_test("defra.cli.hub.diagnostics")]
fn a_hub_serves_its_counters_read_only_with_diagnostics() {
    let root = TempDir::new().expect("temporary rootdir");
    let (_hub, lines) = hub_started(&root, &"ab".repeat(32), &["--diagnostics", "127.0.0.1:0"]);
    let address = stats_address(&lines);
    assert!(
        !lines.iter().any(|line| line.contains(NOT_LOOPBACK)),
        "a loopback address drew the warning: {lines:#?}"
    );
    assert_eq!(
        stats(address),
        serde_json::json!({
            "open": false,
            "members": 1,
            "refusals": {},
            "uncounted_refusals": 0,
            "max_counted_peers": 1024,
            "carriers_opened": 0,
        })
    );

    // Every refused method offers GET alone, the one the route answers.
    for method in ["POST", "HEAD"] {
        let answer = http(
            address,
            &format!(
                "{method} /api/v1/hub/stats HTTP/1.1\r\nHost: hub\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(
            answer.starts_with("HTTP/1.1 405"),
            "{method} answer: {answer}"
        );
        let allow: Vec<&str> = answer
            .lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(name, _)| name.eq_ignore_ascii_case("allow"))
            .map(|(_, value)| value.trim())
            .collect();
        assert_eq!(allow, ["GET"], "{method} answer: {answer}");
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.hub.diagnostics")]
fn a_hub_counts_a_member_listed_twice_once() {
    let root = TempDir::new().expect("temporary rootdir");
    let member = "ab".repeat(32);
    let (_hub, lines) = hub_started(
        &root,
        &member,
        &[
            "--member",
            &member,
            "--member",
            &member.to_ascii_uppercase(),
            "--member",
            &"cd".repeat(32),
            "--diagnostics",
            "127.0.0.1:0",
        ],
    );
    assert_eq!(stats(stats_address(&lines))["members"], 2);
    assert!(
        lines
            .iter()
            .map(|line| plain(line))
            .any(|line| { line.contains("pinc hub running") && line.ends_with(" members=2") }),
        "the hub logged another member count: {lines:#?}"
    );
}

/// `line` without its colour escapes (`\x1b[..m`).
fn plain(line: &str) -> String {
    let mut plain = String::with_capacity(line.len());
    let mut escape = false;
    for c in line.chars() {
        match (escape, c) {
            (false, '\x1b') => escape = true,
            (false, c) => plain.push(c),
            (true, 'm') => escape = false,
            (true, _) => {}
        }
    }
    plain
}

/// The `host:port` of the diagnostics the hub logged in `lines`.
fn stats_address(lines: &[String]) -> &str {
    let url = lines
        .iter()
        .find_map(|line| line.split_once(DIAGNOSTICS_LINE))
        .map(|(_, url)| {
            url.split(|c: char| c.is_whitespace() || c == '\x1b')
                .next()
                .unwrap_or("")
        })
        .unwrap_or_else(|| panic!("the hub logged no diagnostics address: {lines:#?}"));
    let (address, path) = url
        .strip_prefix("http://")
        .and_then(|rest| rest.split_once('/'))
        .unwrap_or_else(|| panic!("not an http URL: {url}"));
    assert_eq!(path, "api/v1/hub/stats");
    address
}

/// What `GET /api/v1/hub/stats` at `address` answers, checked to be a 200.
fn stats(address: &str) -> serde_json::Value {
    let answer = http(
        address,
        "GET /api/v1/hub/stats HTTP/1.1\r\nHost: hub\r\nConnection: close\r\n\r\n",
    );
    let (head, body) = answer.split_once("\r\n\r\n").expect("an HTTP answer");
    assert!(head.starts_with("HTTP/1.1 200"), "answer: {answer}");
    serde_json::from_str(body).expect("a JSON body")
}

/// What a hub warns when it serves its counters on an address that is not
/// loopback.
const NOT_LOOPBACK: &str = "the hub serves its diagnostics on an address that is not loopback: \
                            anyone who reaches it reads the peer ids the hub refused";

#[test]
#[mantra_macros::req_test("defra.cli.hub.diagnostics")]
fn a_hub_warns_when_it_serves_diagnostics_beyond_loopback() {
    let root = TempDir::new().expect("temporary rootdir");
    let (_hub, lines) = hub_started(&root, &"ab".repeat(32), &["--diagnostics", "0.0.0.0:0"]);
    assert!(
        lines.iter().any(|line| line.contains(NOT_LOOPBACK)),
        "no warning for a wildcard address: {lines:#?}"
    );
}
