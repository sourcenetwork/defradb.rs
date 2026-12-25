//! `defradb hub` run as the process an operator starts (`defra.cli.hub`):
//! started on a rootdir of its own, stopped with a signal, and started again
//! on the same rootdir. The hub is the Rust CLI binary under every client;
//! each start serves its counters (`--diagnostics 127.0.0.1:0`).

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use regolith::sync::{unbounded, Atom, SegQueue};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tempfile::TempDir;
use testo::prelude::*;

use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// How long a stopped hub may take to exit.
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a started hub may take to log where it serves its counters.
const DIAGNOSTICS_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a started hub may take to print the address and carrier lines a
/// scenario reads.
const ADDRESS_TIMEOUT: Duration = Duration::from_secs(10);

/// How long `WaitForCliHubRefusal` waits for the hub to count a refusal,
/// and how often it reads the hub's counters meanwhile.
const REFUSAL_TIMEOUT: Duration = Duration::from_secs(20);
const REFUSAL_POLL: Duration = Duration::from_millis(50);

/// What a hub logs once its counters are served, followed by their URL.
const DIAGNOSTICS_LINE: &str = "Providing hub diagnostics at ";

/// A hub's rootdir, kept across a stop so a start reuses its key file, its
/// process while it runs, and the URL of its running process's counters.
pub struct CliHub {
    root: TempDir,
    running: SegQueue<Child>,
    stats_url: Atom<String>,
    /// The PEM certificate and key a hub started with TLS serves `wss://`
    /// with, written on its first start and reused by every later one.
    tls: Atom<Option<(std::path::PathBuf, std::path::PathBuf)>>,
}

impl Drop for CliHub {
    fn drop(&mut self) {
        while let Some(mut child) = self.running.pop() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// The signal a hub is stopped with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HubSignal {
    /// SIGINT, as Ctrl-C sends.
    #[default]
    Interrupt,
    /// SIGTERM, as a service manager sends.
    Terminate,
}

/// Starts `defradb hub --bind 127.0.0.1:0 --diagnostics 127.0.0.1:0` on the
/// rootdir of hub `name`, made on its first start, and answers
/// `{"address", "peerId"}` from the address it prints, once it serves its
/// counters. The key file is the default `<rootdir>/hub.key`. `members` are
/// the peer key seeds (`NewNode::peer_key_seed`) of the nodes it lists with
/// `--member`; `open` passes `--open` and `relay` `--relay`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartCliHub {
    pub name: String,
    /// Reuse a captured listener address when bringing an unavailable hub back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind: Option<crate::scenario::Text>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub open: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub relay: bool,
    /// Bind a WebSocket carrier listener on a loopback address the OS picks,
    /// so its ticket names one a node with no UDP path still reaches.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ws: bool,
    /// Bind a plain TCP carrier listener on a loopback address the OS picks,
    /// so its ticket names one a node with no UDP path still reaches.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tcp: bool,
    /// Put the WebSocket listener behind TLS (`wss://`) with a self-signed
    /// certificate, whose PEM path a node names as its `pincHubCa`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ws_tls: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for StartCliHub {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run_mut(&self, state: &mut State) -> Result<Value, Failure> {
        self.common.plain(Self::name())?;
        let binary = crate::rust_binary();
        if !binary.is_file() {
            return Err(Failure::unsupported(format!(
                "{}: {} is not built (`cargo build -p cli`, or set DEFRA_RUST_BINARY)",
                Self::name(),
                binary.display()
            )));
        }
        let hub = match state.cli_hubs.get(&self.name) {
            Some(hub) => Arc::clone(hub),
            None => {
                let root = tempfile::tempdir().map_err(|e| {
                    Failure::operation(format!("could not make the hub's rootdir: {e}"))
                })?;
                let hub = Arc::new(CliHub {
                    root,
                    running: SegQueue::new(),
                    stats_url: Atom::new(String::new()),
                    tls: Atom::new(None),
                });
                state.cli_hubs.insert(self.name.clone(), Arc::clone(&hub));
                hub
            }
        };
        let mut command = Command::new(&binary);
        command
            .args([
                "hub",
                "--bind",
                self.bind
                    .as_ref()
                    .map_or("127.0.0.1:0", |bind| bind.as_str()),
                "--no-telemetry",
            ])
            .args(["--diagnostics", "127.0.0.1:0"])
            // Text logs go to stderr, so standard output carries the address
            // alone and `diagnostics_url` reads a plain line, whatever
            // `DEFRA_LOG_FORMAT` the test inherits.
            .args([
                "--log-format",
                "text",
                "--log-output",
                "stderr",
                "--rootdir",
            ])
            .arg(hub.root.path())
            // `RUST_LOG` takes the place of the hub's level (`cli::logging`),
            // so an inherited filter cannot hide its INFO diagnostics line.
            .env("RUST_LOG", "info");
        for seed in &self.members {
            command.args(["--member", &crate::scenario::identity::peer_id(*seed)]);
        }
        if self.open {
            command.arg("--open");
        }
        if self.relay || self.ws || self.tcp {
            command.arg("--relay");
        }
        if self.ws {
            command.args(["--ws", "127.0.0.1:0"]);
            if self.ws_tls {
                let (cert, key) = match hub.tls.load_clone() {
                    Some(pair) => pair,
                    None => {
                        let pair = self_served_certificate(hub.root.path())?;
                        hub.tls.store(Some(pair.clone()));
                        pair
                    }
                };
                command.args(["--ws-tls-cert"]).arg(cert);
                command.args(["--ws-tls-key"]).arg(key);
            }
        }
        if self.tcp {
            command.args(["--tcp", "127.0.0.1:0"]);
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Failure::operation(format!("could not start the hub: {e}")))?;
        let stdout = child.stdout.take();
        let (served_tx, served) = unbounded::<String>();
        if let Some(stderr) = child.stderr.take() {
            // Drained to its end, so the hub never blocks on a full pipe;
            // only the URL of its counters is kept.
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    if let Some(url) = diagnostics_url(&line) {
                        let _ = served_tx.try_send(url.to_owned());
                    }
                }
            });
        }
        hub.running.push(child);
        // The hub prints its own ticket first, then one line per stream
        // carrier it serves (`--ws`, then `--tcp`). Every line goes out as
        // printed; a scenario names the one it wants (`/address`,
        // `/addresses/N`). One `--ws` and one `--tcp` listener print one
        // carrier line each after the address, so exactly that many are read:
        // nothing waits for the hub to exit.
        let count = usize::from(self.ws) + usize::from(self.tcp);
        let mut printed = match stdout {
            Some(stdout) => printed_lines(stdout, count + 1)?,
            None => Vec::new(),
        };
        let Some(address) = printed.first().cloned() else {
            return Err(Failure::operation("the hub printed no address".to_owned()));
        };
        printed.remove(0);
        if printed.len() < count {
            return Err(Failure::operation(format!(
                "hub {} printed {} carrier line(s) where its {} listener(s) promise {count}",
                self.name,
                printed.len(),
                count
            )));
        }
        let carrier_lines = printed;
        let address = address.trim();
        let Some((peer_id, listener)) = address.split_once('@') else {
            return Err(Failure::operation(format!(
                "the hub printed no address: {address:?}"
            )));
        };
        let url =
            match workers::block_on(workers::timeout(DIAGNOSTICS_TIMEOUT, served.recv_async())) {
                Ok(Ok(Some(url))) => url,
                _ => {
                    return Err(Failure::operation(format!(
                        "hub {} served no diagnostics within {DIAGNOSTICS_TIMEOUT:?}",
                        self.name
                    )))
                }
            };
        hub.stats_url.store(url);
        let mut answer = json!({ "address": address, "peerId": peer_id });
        if self.bind.is_some() {
            answer["bind"] = json!(listener);
        }
        // A hub serving stream carriers answers them too, and a scenario
        // names one (`/addresses/N`). A hub serving none answers what it
        // always did, so an unchanged scenario's expectations still hold.
        if !carrier_lines.is_empty() {
            let carriers: Vec<&str> = carrier_lines.iter().map(|line| line.trim()).collect();
            answer["addresses"] = json!(carriers);
            // The certificate a `wss://` hub serves, for a node to trust
            // with `pincHubCa`.
            if let Some((cert, _)) = hub.tls.load_clone() {
                answer["ca"] = json!(cert.display().to_string());
            }
        }
        Ok(answer)
    }
}

/// The first `want` lines `stdout` carries, read on a thread so a hub that
/// prints fewer fails the step under [`ADDRESS_TIMEOUT`] instead of blocking
/// on a pipe that stays open while the hub runs.
fn printed_lines(
    stdout: impl std::io::Read + Send + 'static,
    want: usize,
) -> Result<Vec<String>, Failure> {
    let (tx, rx) = unbounded::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.try_send(line).is_err() {
                break;
            }
        }
    });
    let mut lines = Vec::with_capacity(want);
    while lines.len() < want {
        match workers::block_on(workers::timeout(ADDRESS_TIMEOUT, rx.recv_async())) {
            Ok(Ok(Some(line))) => lines.push(line),
            // The channel closed, or the timeout elapsed: a hub that printed
            // fewer lines than the step expects.
            Ok(_) | Err(_) => break,
        }
    }
    Ok(lines)
}

/// A self-signed certificate for `127.0.0.1`, written under `root`, as the
/// certificate and key PEM paths a hub serves `wss://` with and a node
/// trusts. It lasts the test: nothing in a scenario restarts it.
fn self_served_certificate(
    root: &std::path::Path,
) -> Result<(std::path::PathBuf, std::path::PathBuf), Failure> {
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()])
        .map_err(|e| Failure::operation(format!("could not make a TLS certificate: {e}")))?;
    let cert_path = root.join("ws-tls-cert.pem");
    let key_path = root.join("ws-tls-key.pem");
    std::fs::write(&cert_path, cert.cert.pem())
        .map_err(|e| Failure::operation(format!("could not write {}: {e}", cert_path.display())))?;
    std::fs::write(&key_path, cert.signing_key.serialize_pem())
        .map_err(|e| Failure::operation(format!("could not write {}: {e}", key_path.display())))?;
    Ok((cert_path, key_path))
}

impl Action for WaitForCliHubCarriers {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// The URL in a hub's `Providing hub diagnostics at <url>` line, which ends
/// at whitespace or at a colour escape.
fn diagnostics_url(line: &str) -> Option<&str> {
    let url = line.split_once(DIAGNOSTICS_LINE)?.1;
    url.split(|c: char| c.is_whitespace() || c == '\x1b').next()
}

impl Action for StartCliHub {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Reads hub `name`'s counters (`GET /api/v1/hub/stats`) until they count a
/// refusal of the node of peer key seed `peer_key_seed`
/// (`NewNode::peer_key_seed`), for up to 20 s, and answers `{"refusals"}`:
/// the proof that the hub's refusal path ran for that node.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitForCliHubRefusal {
    pub name: String,
    pub peer_key_seed: u64,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for WaitForCliHubRefusal {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        self.common.plain(Self::name())?;
        let hub = state
            .cli_hubs
            .get(&self.name)
            .ok_or_else(|| Failure::operation(format!("no hub {}", self.name)))?;
        let url = hub.stats_url.load_clone();
        let peer_id = crate::scenario::identity::peer_id(self.peer_key_seed);
        let deadline = Instant::now() + REFUSAL_TIMEOUT;
        loop {
            // As in `WaitForCliHubCarriers`: asked before the fetch, so the
            // last poll fails as "counted no refusal", not as a zero-budget
            // fetch.
            if Instant::now() > deadline {
                return Err(Failure::operation(format!(
                    "hub {} counted no refusal of {peer_id} within {REFUSAL_TIMEOUT:?}",
                    self.name
                )));
            }
            let budget = deadline.saturating_duration_since(Instant::now());
            let stats: Value =
                serde_json::from_str(&fetch(state, url.clone(), budget)?).map_err(|e| {
                    Failure::operation(format!("hub {} answered no stats: {e}", self.name))
                })?;
            if let Some(refusals) = stats["refusals"][&peer_id].as_u64().filter(|n| *n >= 1) {
                return Ok(json!({ "refusals": refusals }));
            }
            std::thread::sleep(REFUSAL_POLL);
        }
    }
}

/// Reads hub `name`'s counters (`GET /api/v1/hub/stats`) until it counts at
/// least `carriers` carriers opened, for up to 20 s, and answers
/// `{"carriersOpened"}`: the proof that a node reached the hub over a
/// carrier it serves, rather than over UDP alone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitForCliHubCarriers {
    pub name: String,
    #[serde(default = "one")]
    pub carriers: u64,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

/// The default `carriers` a `WaitForCliHubCarriers` asks for.
const fn one() -> u64 {
    1
}

impl Default for WaitForCliHubCarriers {
    fn default() -> Self {
        Self {
            name: String::new(),
            carriers: one(),
            expected_data: Value::Null,
            expected_error: None,
            common: Common::default(),
        }
    }
}

impl Op for WaitForCliHubCarriers {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        self.common.plain(Self::name())?;
        let hub = state
            .cli_hubs
            .get(&self.name)
            .ok_or_else(|| Failure::operation(format!("no hub {}", self.name)))?;
        let url = hub.stats_url.load_clone();
        let deadline = Instant::now() + REFUSAL_TIMEOUT;
        loop {
            // Asked before the fetch, not after: a zero budget fails the
            // fetch as "did not answer within 0ns", which reads as a broken
            // hub rather than as the carriers that never came.
            if Instant::now() > deadline {
                return Err(Failure::operation(format!(
                    "hub {} opened no {} carrier within {REFUSAL_TIMEOUT:?}",
                    self.name, self.carriers
                )));
            }
            let budget = deadline.saturating_duration_since(Instant::now());
            let stats: Value =
                serde_json::from_str(&fetch(state, url.clone(), budget)?).map_err(|e| {
                    Failure::operation(format!("hub {} answered no stats: {e}", self.name))
                })?;
            if let Some(opened) = stats["carriers_opened"]
                .as_u64()
                .filter(|n| *n >= self.carriers)
            {
                return Ok(json!({ "carriersOpened": opened }));
            }
            std::thread::sleep(REFUSAL_POLL);
        }
    }
}

/// The body of a `GET url`, run on the network edge within `budget`: a hub
/// that stops answering mid-request fails the poll by its deadline.
fn fetch(state: &State, url: String, budget: Duration) -> Result<String, Failure> {
    let edge = crate::client_type::network_edge();
    let task = edge.clone().spawn(async move {
        let response = net::http::Client::new(edge)
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("GET {url}: {e}"))?;
        response
            .bytes()
            .await
            .map_err(|e| format!("GET {url}: {e}"))
    });
    let body = state
        .block_on(task.within(budget))
        .map_err(|e| {
            Failure::operation(format!(
                "the hub's stats did not answer within {budget:?}: {e}"
            ))
        })?
        .map_err(Failure::operation)?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

impl Action for WaitForCliHubRefusal {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Sends hub `name` a signal and waits for it to exit, answering
/// `{"exitCode"}`. Its rootdir stays for a later `StartCliHub`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopCliHub {
    pub name: String,
    #[serde(default)]
    pub signal: HubSignal,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for StopCliHub {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run_mut(&self, state: &mut State) -> Result<Value, Failure> {
        self.common.plain(Self::name())?;
        let mut child = state
            .cli_hubs
            .get(&self.name)
            .and_then(|hub| hub.running.pop())
            .ok_or_else(|| Failure::operation(format!("no running hub {}", self.name)))?;
        signal(&child, self.signal)?;
        let deadline = Instant::now() + EXIT_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Failure::operation(format!(
                        "the hub did not exit within {EXIT_TIMEOUT:?} of {:?}",
                        self.signal
                    )));
                }
                Err(e) => return Err(Failure::operation(format!("waiting on the hub: {e}"))),
            }
        };
        Ok(json!({ "exitCode": status.code() }))
    }
}

impl Action for StopCliHub {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Sends the signal with kill(1): the child is not reaped yet, so its pid
/// still names it.
#[cfg(unix)]
fn signal(child: &Child, signal: HubSignal) -> Result<(), Failure> {
    let name = match signal {
        HubSignal::Interrupt => "INT",
        HubSignal::Terminate => "TERM",
    };
    let status = Command::new("kill")
        .args(["-s", name, &child.id().to_string()])
        .status()
        .map_err(|e| Failure::operation(format!("could not run kill: {e}")))?;
    match status.success() {
        true => Ok(()),
        false => Err(Failure::operation(format!(
            "kill -s {name} {} failed: {status}",
            child.id()
        ))),
    }
}

#[cfg(not(unix))]
fn signal(_: &Child, signal: HubSignal) -> Result<(), Failure> {
    Err(Failure::unsupported(format!(
        "StopCliHub {signal:?}: signals are Unix only"
    )))
}
