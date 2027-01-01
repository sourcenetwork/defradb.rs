//! A `defradb start` node in a process of its own, of this workspace's
//! binary or Go's, so a scenario reaches the server, the P2P setup and the
//! flag handling that binary runs, not the harness's embedded copy of them.
//!
//! The node binds `127.0.0.1:0` for HTTP and logs the address it got; a
//! thread per stream reads its log and sends it on a channel, so nothing
//! polls, and every URL the node says it serves at is kept, in order. That
//! line is INFO, so a Rust child runs with `RUST_LOG` set to its own level
//! plus INFO for the server's target: whatever level the node logs at, the
//! line is written.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kovan_channel::RecvDeadline;
use regolith::sync::{ArrayQueue, Atom, Notify};
use tempfile::TempDir;

use crate::nodes::{ProcessBinary, ProcessStart};

/// The line the HTTP server logs with the address it bound.
const READY: &str = "Providing HTTP API at ";
const READY_TIMEOUT: Duration = Duration::from_secs(30);
/// How many of the node's latest lines after it serves are kept for a
/// restart failure to report.
const TAIL_LINES: usize = 64;
/// The target of the ready line (`defra_http::server`).
const READY_TARGET: &str = "defra_http::server";
/// The secret the test keyrings are locked with.
const KEYRING_SECRET: &str = "testo-keyring-secret";

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("could not prepare the node's process: {0}")]
    Setup(#[from] std::io::Error),
    #[error("defradb start exited ({status}) before serving HTTP:\n{log}")]
    Exited {
        status: std::process::ExitStatus,
        log: String,
    },
    #[error("defradb start was not ready after {READY_TIMEOUT:?}:\n{log}")]
    NotReady { log: String },
    #[error("defradb start ended before it served HTTP again:\n{log}")]
    Ended { log: String },
    #[error("defradb start did not serve HTTP again after {READY_TIMEOUT:?}:\n{log}")]
    RestartTimeout { log: String },
    #[error("could not add the node's key to its keyring:\n{output}")]
    Keyring { output: String },
    #[error("defradb start served a node the harness's config check refuses")]
    ServedAnyway,
}

/// A node identity's private key as Go's keyring stores it under
/// `node-identity-key`: `<key type>:<raw key>`.
#[derive(Clone, Debug)]
pub struct NodeKey {
    pub key_type: &'static str,
    pub raw: Vec<u8>,
}

/// How a node starts: `defradb start` of `binary`, with the flags the
/// scenario writes and what the harness adds to them.
#[derive(Clone)]
pub struct StartOptions {
    pub binary: ProcessBinary,
    pub path: PathBuf,
    /// Whether the node runs P2P. Go gets `--no-p2p` without it; a Rust
    /// node's own flags and config decide, as `defradb start` reads them.
    pub p2p: bool,
    /// Go's libp2p listen address; `None` leaves the binary's default.
    pub p2p_addr: Option<String>,
    /// The node's data, which survives a restart; `None` keeps it in a
    /// directory of this process's own.
    pub dir: Option<PathBuf>,
    /// Start with node access control on, owned by `identity`.
    pub nac: bool,
    /// The client identity's private key (hex) that owns the node's NAC.
    pub identity: Option<String>,
    /// The node identity Go's node loads from its keyring.
    pub node_key: Option<NodeKey>,
    /// Whether the node signs the commits it writes.
    pub signing: bool,
    pub se_key: Option<[u8; 32]>,
    /// `--development`, which a purge needs.
    pub development: bool,
    /// Keep the keyring on even with no key to add first.
    pub keyring: bool,
    /// The `defradb start` flags the scenario writes, passed through as
    /// written.
    pub start_args: Vec<String>,
    /// What the harness adds to them, and the config the child reads.
    pub start: ProcessStart,
    /// Leave a Rust child its own worker placement, without the caller's
    /// `DEFRA_WORKER_PLACEMENT`; unset, it runs unpinned unless its flags or
    /// config name a placement.
    pub product_placement: bool,
    /// The private directory used by the action-listing fixture.
    pub action_gate_dir: Option<PathBuf>,
    /// The hub a Rust child names when neither its flags nor its config
    /// name one.
    pub hub: Option<String>,
}

impl Default for StartOptions {
    fn default() -> Self {
        Self {
            binary: crate::nodes::ProcessBinary::Rust,
            path: PathBuf::new(),
            p2p: false,
            p2p_addr: None,
            dir: None,
            nac: false,
            identity: None,
            node_key: None,
            signing: false,
            se_key: None,
            development: false,
            keyring: false,
            start_args: Vec::new(),
            start: crate::nodes::ProcessStart::default(),
            action_gate_dir: None,
            hub: None,
            product_placement: false,
        }
    }
}

/// A running `defradb start` process, killed when dropped; a rootdir of its
/// own goes with it.
pub struct StartProcess {
    child: Child,
    logs: Arc<Logs>,
    boot_log: String,
    _root: TempDir,
}

impl Drop for StartProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What the log threads send: each line before the node serves HTTP, then
/// the fact that it does.
enum Log {
    Line(String),
    Ready,
}

/// The node's log, read by one thread per stream it writes to.
struct Logs {
    /// Each URL the node has said it serves HTTP at, in order: a purge
    /// restarts it in place and it says so again.
    urls: Atom<Vec<String>>,
    /// Wakes a waiter whenever `urls` grows, or the process ends.
    ready: Notify,
    /// The streams still open; the process is done once both close.
    open: Arc<AtomicUsize>,
    /// The latest lines of both streams once the node serves, oldest first.
    tail: ArrayQueue<String>,
}

impl Logs {
    /// Whether the process's log has ended, so nothing more will be said.
    fn gone(&self) -> bool {
        self.open.load(Ordering::Acquire) == 0
    }

    /// Keeps `line` in the tail, dropping the oldest line when it is full.
    fn keep(&self, mut line: String) {
        while let Err(back) = self.tail.push(line) {
            self.tail.pop();
            line = back;
        }
    }

    /// The tail's lines, taken out of it.
    fn take_tail(&self) -> String {
        let mut text = String::new();
        while let Some(line) = self.tail.pop() {
            text.push_str(&line);
            text.push('\n');
        }
        text
    }

    /// Sends the stream's lines until the node serves HTTP, then each URL it
    /// serves at, and keeps the rest in the tail. `log` is the stream's own
    /// sender, so the channel disconnects once the last stream has ended and
    /// nothing else holds a sender.
    fn read(&self, stream: impl Read, log: kovan_channel::unbounded::Sender<Log>) {
        let mut served = false;
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            match ready_url(&line) {
                Some(url) => {
                    self.urls.rcu(|seen| {
                        let mut seen = seen.clone();
                        seen.push(url.clone());
                        seen
                    });
                    served = true;
                    log.send(Log::Ready);
                    self.ready.notify_waiters();
                }
                None if !served => log.send(Log::Line(line)),
                None => self.keep(line),
            }
        }
        // The last stream to close means the process is gone, so a waiter
        // stops rather than waiting out its deadline.
        if self.open.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.ready.notify_waiters();
        }
    }
}

impl StartProcess {
    /// Start `defradb` at `options.path` as `options` say, and wait for its
    /// HTTP API.
    pub fn start(options: &StartOptions) -> crate::Result<Self> {
        let root = tempfile::tempdir().map_err(StartError::Setup)?;
        let rootdir = match &options.dir {
            Some(dir) => dir.clone(),
            None => root.path().join("data"),
        };
        // A child reads `config.yaml` from its rootdir, as `defradb start`
        // does; the flags it is given win over it.
        if let Some(config) = options.start.config.as_deref() {
            std::fs::create_dir_all(&rootdir).map_err(StartError::Setup)?;
            std::fs::write(rootdir.join("config.yaml"), config).map_err(StartError::Setup)?;
        }
        // The node reads its identity and its searchable-encryption key from
        // its keyring, so they go there first.
        let mut keys: Vec<(&str, Vec<u8>)> = Vec::new();
        if let Some(key) = &options.node_key {
            let mut stored = format!("{}:", key.key_type).into_bytes();
            stored.extend_from_slice(&key.raw);
            keys.push(("node-identity-key", stored));
        }
        if let Some(key) = options.se_key {
            keys.push(("searchable-encryption-key", key.to_vec()));
        }
        for (name, key) in &keys {
            add_key(&options.path, &rootdir, name, key)?;
        }
        let mut command = Command::new(&options.path);
        if let Some(dir) = &options.action_gate_dir {
            command.env("DEFRA_TEST_ACTION_GATE", dir);
        }
        let args = match options.binary {
            ProcessBinary::Go => go_args(options, &rootdir),
            ProcessBinary::Rust => {
                // `RUST_LOG` takes the place of the node's level
                // (`cli::logging`), so it carries that level along with the
                // ready line's target.
                command.env(
                    "RUST_LOG",
                    format!("{},{READY_TARGET}=info", options.start.log_level),
                );
                if options.product_placement {
                    command.env_remove("DEFRA_WORKER_PLACEMENT");
                }
                rust_args(options, &rootdir)
            }
        };
        command.args(args);
        if keys.is_empty() && !options.keyring {
            command.arg("--no-keyring");
        } else {
            command.env("DEFRA_KEYRING_SECRET", KEYRING_SECRET);
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(StartError::Setup)?;
        let (sender, log) = kovan_channel::unbounded();
        let logs = Arc::new(Logs {
            urls: Atom::new(Vec::new()),
            ready: Notify::new(),
            open: Arc::new(AtomicUsize::new(2)),
            tail: ArrayQueue::new(TAIL_LINES),
        });
        // Reads both streams to their end, so the process never blocks on a
        // full pipe. Go logs its ready line on stderr; a Rust node writes
        // where `--log-output` says, stderr by default.
        //
        // Each reader owns a clone of the only sender, so the channel
        // disconnects once the last stream has ended and nothing else holds
        // a sender: a child that dies before serving does not wait out the
        // deadline.
        for stream in [
            Box::new(child.stdout.take().expect("piped stdout")) as Box<dyn Read + Send>,
            Box::new(child.stderr.take().expect("piped stderr")),
        ] {
            let logs = logs.clone();
            let sender = sender.clone();
            std::thread::spawn(move || logs.read(stream, sender));
        }
        drop(sender);
        let deadline = Instant::now() + READY_TIMEOUT;
        let mut text = String::new();
        let ready: crate::Result<String> = loop {
            match log.recv_deadline(deadline) {
                // A queued message comes before the deadline is checked, so
                // the deadline is checked here too: a node ready late is not
                // ready.
                RecvDeadline::Msg(_) if Instant::now() >= deadline => {
                    break Err(StartError::NotReady { log: text }.into());
                }
                RecvDeadline::Msg(Log::Ready) => break Ok(std::mem::take(&mut text)),
                RecvDeadline::Msg(Log::Line(line)) => {
                    text.push_str(&line);
                    text.push('\n');
                }
                RecvDeadline::Timeout => {
                    break Err(StartError::NotReady { log: text }.into());
                }
                // Both pipes closed. The child has usually exited, but its
                // exit may land just after the pipes close: wait for it
                // rather than reporting a timeout and dropping its status.
                RecvDeadline::Disconnected => match wait_exit(&mut child, deadline) {
                    Ok(Some(status)) => break Err(StartError::Exited { status, log: text }.into()),
                    Ok(None) => break Err(StartError::NotReady { log: text }.into()),
                    Err(error) => break Err(StartError::Setup(error).into()),
                },
            }
        };
        let boot_log = match ready {
            Ok(boot_log) => boot_log,
            Err(failure) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(failure);
            }
        };
        let process = Self {
            child,
            logs,
            boot_log,
            _root: root,
        };
        // The harness's config check refused the config, and the binary
        // served the node anyway: no expected refusal matches that.
        match options.start.config_refused {
            true => Err(StartError::ServedAnyway.into()),
            false => Ok(process),
        }
    }

    /// The log lines received before the one saying the node first served
    /// HTTP. Each stream has its own reader, so an earlier line on the other
    /// stream can arrive later and be missed.
    pub fn boot_log(&self) -> &str {
        &self.boot_log
    }

    /// The URL the node serves at.
    pub fn url(&self) -> crate::Result<String> {
        self.logs.urls.load().first().cloned().ok_or_else(|| {
            crate::Error::operation("defradb start serves before it was handed over".to_owned())
        })
    }

    /// How many times the node has said it serves HTTP.
    pub fn ready_count(&self) -> usize {
        self.logs.urls.load().len()
    }

    /// Stop the process where it is, without ending it.
    #[cfg(unix)]
    pub fn freeze(&self) -> crate::Result<()> {
        self.signal(libc::SIGSTOP)
    }

    /// Kill the process with SIGKILL and wait until it is gone. Another clone
    /// of the test's state may hold it, so dropping it is not enough.
    #[cfg(unix)]
    pub fn kill(&self) -> crate::Result<()> {
        self.signal(libc::SIGKILL)?;
        // SAFETY: `siginfo_t` is plain data, valid when zeroed.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // WNOWAIT leaves the exit status for the child's own wait on drop.
        let flags = libc::WEXITED | libc::WNOWAIT;
        // SAFETY: `info` outlives the call, and the ID is this process's child.
        match unsafe { libc::waitid(libc::P_PID, self.child.id(), &mut info, flags) } {
            0 => Ok(()),
            _ => Err(StartError::Setup(std::io::Error::last_os_error()).into()),
        }
    }

    #[cfg(unix)]
    fn signal(&self, signal: libc::c_int) -> crate::Result<()> {
        // SAFETY: kill(2) takes no pointers, and the child is not reaped
        // before it is dropped, so its ID is still its own.
        match unsafe { libc::kill(self.child.id() as libc::pid_t, signal) } {
            0 => Ok(()),
            _ => Err(StartError::Setup(std::io::Error::last_os_error()).into()),
        }
    }

    #[cfg(not(unix))]
    pub fn freeze(&self) -> crate::Result<()> {
        Err(crate::Error::operation(
            "no SIGSTOP on this platform".to_owned(),
        ))
    }

    #[cfg(not(unix))]
    pub fn kill(&self) -> crate::Result<()> {
        Err(crate::Error::operation(
            "no SIGKILL on this platform".to_owned(),
        ))
    }

    /// Wait for the node to serve again after `seen` ready lines, and answer
    /// the URL it serves at.
    pub fn wait_restarted(&self, seen: usize) -> crate::Result<String> {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let notified = self.logs.ready.notified();
            if let Some(url) = self.logs.urls.load().get(seen).cloned() {
                return Ok(url);
            }
            if self.logs.gone() {
                return Err(StartError::Ended {
                    log: self.logs.take_tail(),
                }
                .into());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(StartError::RestartTimeout {
                    log: self.logs.take_tail(),
                }
                .into());
            }
            drop(workers::block_on(workers::timeout(
                deadline - now,
                notified,
            )));
        }
    }
}

/// The flags a Go node runs with: the harness's own, Go's store and libp2p
/// listen address, then the scenario's as written.
fn go_args(options: &StartOptions, rootdir: &Path) -> Vec<String> {
    let store = match options.dir {
        Some(_) => "badger",
        None => "memory",
    };
    let named = |flag: &str| flag_named(&options.start_args, flag);
    let mut args = vec![
        "--rootdir".to_owned(),
        rootdir.display().to_string(),
        "--no-log-color".to_owned(),
        "start".to_owned(),
        "--url".to_owned(),
        "127.0.0.1:0".to_owned(),
    ];
    args.extend(harness_args(options, named, signed_docs_run()));
    args.push("--no-telemetry".to_owned());
    // A store the scenario's flags or config name is the one it runs on.
    if !store_named(options.start.config.as_deref(), &options.start_args) {
        args.extend(["--store".to_owned(), store.to_owned()]);
    }
    if !named("--no-p2p") && !named("--p2paddr") {
        args.extend(match (options.p2p, &options.p2p_addr) {
            (false, _) => vec!["--no-p2p".to_owned()],
            (true, Some(address)) => vec!["--p2paddr".to_owned(), address.clone()],
            (true, None) => Vec::new(),
        });
    }
    args.extend(options.start_args.iter().cloned());
    args
}

/// The flags a Rust node runs with: the harness's own, its store, hub and
/// port defaults where neither its flags nor its config name them, then its
/// own flags as written.
fn rust_args(options: &StartOptions, rootdir: &Path) -> Vec<String> {
    let hub = options.hub.as_deref().unwrap_or_default();
    let named = |flag: &str| flag_named(&options.start_args, flag);
    let mut args = vec!["--rootdir".to_owned(), rootdir.display().to_string()];
    args.extend(["--url", "127.0.0.1:0", "--no-telemetry"].map(str::to_owned));
    // The readers parse text from either stream, so these are defaults only:
    // `defradb start` refuses a flag the scenario's own flags give again.
    for (flag, value) in [
        ("--log-format", Some("text")),
        ("--log-output", Some("stderr")),
        ("--no-log-color", None),
    ] {
        if !named(flag) {
            args.push(flag.to_owned());
            args.extend(value.map(str::to_owned));
        }
    }
    args.push("start".to_owned());
    args.extend(harness_args(options, named, signed_docs_run()));
    if options.start.no_p2p && !named("--no-p2p") && !named("--p2paddr") {
        args.push("--no-p2p".to_owned());
    }
    args.extend(rust_defaults(&options.start, hub));
    if !options.product_placement
        && !named(crate::placement::UNPINNED_START[0])
        && !config_names(options.start.config.as_deref(), "workers", "placement")
    {
        args.extend(crate::placement::UNPINNED_START.map(str::to_owned));
    }
    args.extend(options.start_args.iter().cloned());
    args
}

/// The harness's defaults for a Rust node's `defradb start`: one for each
/// setting neither the scenario's flags nor its config name, so neither is
/// overridden and no flag is given twice.
pub(crate) fn rust_defaults(start: &ProcessStart, hub: &str) -> Vec<String> {
    let mut defaults = Vec::new();
    if let Some(store) = &start.default_store {
        defaults.extend(["--store".to_owned(), store.clone()]);
    }
    if start.default_hub {
        defaults.extend(["--pinc-hubs".to_owned(), hub.to_owned()]);
    }
    if start.any_port {
        defaults.extend(["--pinc-bind-port".to_owned(), "0".to_owned()]);
    }
    defaults
}

/// Whether the scenario's own flags already give a flag, which `defradb
/// start` refuses to see twice.
trait FlagNamed: Fn(&str) -> bool {}

impl<CallbackImplementation> FlagNamed for CallbackImplementation where
    CallbackImplementation: Fn(&str) -> bool + ?Sized
{
}

/// The flags the harness gives a node beside its own. Go gets backbone's
/// `TestCluster` set: development mode, encryption and signing off, unless
/// the node signs or the `signed-docs` multiplier turns signing on, with
/// searchable encryption on only when the node has its key. A Rust node
/// takes its encryption, signing and searchable encryption from its own
/// flags and config, as `defradb start` reads them: only development mode
/// is the harness's. `named` answers whether a flag is already given, and
/// `signed_docs` whether the run's multipliers turn signing on.
fn harness_args(options: &StartOptions, named: impl FlagNamed, signed_docs: bool) -> Vec<String> {
    let go = options.binary == ProcessBinary::Go;
    let mut args = Vec::new();
    for (flag, wanted) in [
        ("--development", options.development),
        ("--no-encryption", go),
        ("--no-searchable-encryption", go && options.se_key.is_none()),
        ("--no-signing", go && !signs(options, signed_docs)),
        ("--node-acp-enable", go && options.nac),
    ] {
        if wanted && !named(flag) {
            args.push(flag.to_owned());
        }
    }
    if go && options.nac && !named("--identity") {
        if let Some(key) = &options.identity {
            args.extend(["--identity".to_owned(), key.clone()]);
        }
    }
    args
}

/// Waits for `child` to exit, answering its status, or `None` if `deadline`
/// passes first. The pipes are closed by now, so the child is on its way out;
/// `std` offers only a blocking `wait`, which would outlast the deadline.
pub(crate) fn wait_exit(
    child: &mut Child,
    deadline: Instant,
) -> std::io::Result<Option<ExitStatus>> {
    const POLL: Duration = Duration::from_millis(10);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        std::thread::sleep(POLL.min(deadline - now));
    }
}

/// Whether `start_args` name `flag`, as `--flag value` or `--flag=value`:
/// `defradb start` refuses a flag given twice, so a harness default for it
/// is left out.
pub(crate) fn flag_named(start_args: &[String], flag: &str) -> bool {
    start_args.iter().any(|arg| {
        arg.strip_prefix(flag)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    })
}

/// Whether a scenario's `config.yaml` or its `defradb start` flags name a
/// store: the loaded config holds the default either way.
pub(crate) fn store_named(config: Option<&str>, start_args: &[String]) -> bool {
    flag_named(start_args, "--store") || config_names(config, "datastore", "store")
}

/// Whether a `config.yaml` body sets `section.key`, whatever its value: the
/// loaded config cannot tell a key written as its default from one left out.
pub(crate) fn config_names(config: Option<&str>, section: &str, key: &str) -> bool {
    config.is_some_and(|body| cli::config::config_names(body, section, key))
}

/// Whether the node signs: it says so, or the `signed-docs` multiplier turns
/// signing on, as backbone's `TestCluster` did.
fn signs(options: &StartOptions, signed_docs: bool) -> bool {
    options.signing || signed_docs
}

/// Whether this run's `DEFRA_MULTIPLIERS` turns signing on.
fn signed_docs_run() -> bool {
    signed_docs(std::env::var("DEFRA_MULTIPLIERS").ok().as_deref())
}

/// Whether `DEFRA_MULTIPLIERS` names the `signed-docs` multiplier, which turns
/// signing on.
fn signed_docs(multipliers: Option<&str>) -> bool {
    multipliers.is_some_and(|list| list.split(',').any(|m| m.trim() == "signed-docs"))
}

/// The URL a line says the node serves at, if the line is a ready line. A
/// JSON line (`--log-format json`) is read by its message: tracing's
/// `fields.message`, or Go's `msg`.
fn ready_url(line: &str) -> Option<String> {
    let message: std::borrow::Cow<'_, str> = match line.trim_start().starts_with('{') {
        true => {
            let entry: serde_json::Value = serde_json::from_str(line).ok()?;
            let message = entry
                .pointer("/fields/message")
                .or_else(|| entry.get("msg"))?;
            message.as_str()?.to_owned().into()
        }
        false => line.into(),
    };
    message
        .split_once(READY)
        .and_then(|(_, url)| url.split_whitespace().next())
        .map(str::to_owned)
}

/// Store `key` under `name` in the keyring of the node rooted at `rootdir`,
/// as `defradb keyring add` stores an external key.
fn add_key(binary: &Path, rootdir: &Path, name: &str, key: &[u8]) -> Result<(), StartError> {
    let output = Command::new(binary)
        .arg("--rootdir")
        .arg(rootdir)
        .args(["keyring", "add", name, &hex::encode(key)])
        .env("DEFRA_KEYRING_SECRET", KEYRING_SECRET)
        .stdin(Stdio::null())
        .output()?;
    match output.status.success() {
        true => Ok(()),
        false => Err(StartError::Keyring {
            output: String::from_utf8_lossy(&output.stderr).into_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{ready_url, signed_docs, StartOptions, StartProcess};
    use crate::nodes::{ProcessBinary, ProcessStart};

    /// A child that exits at once is reported as `Exited`, with its status,
    /// well under the readiness deadline: the reader threads carry the only
    /// senders, so both streams closing disconnects the log channel.
    #[cfg(unix)]
    #[test]
    fn a_child_that_exits_before_serving_is_reported_as_exited() {
        let started = Instant::now();
        let failure = match StartProcess::start(&StartOptions {
            binary: crate::nodes::ProcessBinary::Rust,
            // `/usr/bin/true` parses no flags and exits at once, so the node
            // never serves HTTP.
            path: std::path::PathBuf::from("/usr/bin/true"),
            ..Default::default()
        }) {
            Ok(_) => panic!("a child that serves nothing was started"),
            Err(error) => error.to_string(),
        };
        assert!(
            failure.contains("exited"),
            "the child's exit is not what was reported: {failure}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the child's exit was waited out, not noticed: {failure}"
        );
    }

    #[test]
    fn reads_the_bound_address_from_the_ready_line() {
        let log = "INF node Providing HTTP API at http://127.0.0.1:58132 ExplorerEnabled=true";
        assert_eq!(ready_url(log).as_deref(), Some("http://127.0.0.1:58132"));
    }

    /// A JSON log's ready line gives the bare URL, not the JSON around it.
    #[test]
    fn reads_the_bound_address_from_a_json_ready_line() {
        let rust = r#"{"timestamp":"t","level":"INFO","fields":{"message":"Providing HTTP API at http://127.0.0.1:58132"},"target":"defra_http::server"}"#;
        assert_eq!(ready_url(rust).as_deref(), Some("http://127.0.0.1:58132"));
        let go = r#"{"time":"t","level":"INFO","msg":"Providing HTTP API at http://127.0.0.1:9181","ExplorerEnabled":true}"#;
        assert_eq!(ready_url(go).as_deref(), Some("http://127.0.0.1:9181"));
    }

    #[test]
    fn a_line_without_the_marker_is_no_ready_line() {
        assert_eq!(ready_url("INF cli Starting DefraDB"), None);
    }

    #[test]
    fn signs_only_under_the_signed_docs_multiplier() {
        assert!(signed_docs(Some("signed-docs")));
        assert!(signed_docs(Some("foo, signed-docs")));
        assert!(!signed_docs(Some("foo")));
        assert!(!signed_docs(None));
    }

    /// A log flag the scenario gives replaces the harness's default rather
    /// than going to `defradb start` twice.
    #[test]
    fn a_rust_node_keeps_the_log_output_its_flags_name() {
        let options = StartOptions {
            start_args: vec!["--log-output".to_owned(), "stdout".to_owned()],
            ..Default::default()
        };
        let args = super::rust_args(&options, std::path::Path::new("/tmp/rust-node"));
        assert_eq!(
            args.iter().filter(|arg| *arg == "--log-output").count(),
            1,
            "{args:?}"
        );
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--log-output", "stdout"]));
        assert!(args.windows(2).any(|pair| pair == ["--log-format", "text"]));
    }

    /// `defradb start` refuses a flag given twice and a flag wins over the
    /// config file, so the harness names a placement only where neither does.
    #[test]
    fn a_rust_node_keeps_the_worker_placement_it_names() {
        let flags = |options: &StartOptions| {
            super::rust_args(options, std::path::Path::new("/tmp/rust-node"))
                .into_iter()
                .filter(|arg| arg.starts_with("--worker-placement"))
                .count()
        };
        let named = StartOptions {
            start_args: vec!["--worker-placement=spread".to_owned()],
            ..Default::default()
        };
        let configured = StartOptions {
            start: ProcessStart {
                config: Some("workers:\n  placement: spread\n".to_owned()),
                ..Default::default()
            },
            ..Default::default()
        };
        let product = StartOptions {
            product_placement: true,
            ..Default::default()
        };
        assert_eq!(flags(&StartOptions::default()), 1);
        assert_eq!(flags(&named), 1);
        assert_eq!(flags(&configured), 0);
        assert_eq!(flags(&product), 0);
    }

    /// A child that closes its pipes and only then exits is still reported
    /// by its exit status, not as a node that was never ready: its pipes
    /// closing says it is leaving, not that it has.
    #[cfg(unix)]
    #[test]
    fn a_child_that_closes_its_pipes_before_exiting_keeps_its_status() {
        use std::os::unix::fs::PermissionsExt;

        // A stand-in for `defradb start`: it drops both streams at once and
        // exits a moment later, so the pipes end before the process does.
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("exit-late");
        std::fs::write(
            &script,
            "#!/bin/sh\nexec >/dev/null 2>&1\nsleep 0.3\nexit 7\n",
        )
        .expect("write script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("make it executable");

        let failure = match StartProcess::start(&StartOptions {
            path: script,
            ..Default::default()
        }) {
            Ok(_) => panic!("a child that serves nothing was started"),
            Err(error) => error.to_string(),
        };
        assert!(
            failure.contains("exited"),
            "the child's exit is not what was reported: {failure}"
        );
    }

    /// config, as `defradb start` reads them: the harness adds none of
    /// backbone's Go defaults, so a migrated scenario keeps the signing it
    /// had. Go keeps them.
    #[test]
    fn a_rust_node_gets_no_signing_or_encryption_flag_of_the_harness_s() {
        let options = |binary| StartOptions {
            binary,
            ..Default::default()
        };
        let rust = super::harness_args(&options(ProcessBinary::Rust), |_| false, false);
        for flag in [
            "--no-signing",
            "--no-encryption",
            "--no-searchable-encryption",
            "--node-acp-enable",
        ] {
            assert!(
                !rust.contains(&flag.to_owned()),
                "a Rust node was given {flag}: {rust:?}"
            );
        }
        let go = super::harness_args(&options(ProcessBinary::Go), |_| false, false);
        for flag in [
            "--no-signing",
            "--no-encryption",
            "--no-searchable-encryption",
        ] {
            assert!(
                go.contains(&flag.to_owned()),
                "a Go node lost {flag}: {go:?}"
            );
        }
        let signed = super::harness_args(&options(ProcessBinary::Go), |_| false, true);
        assert!(
            !signed.contains(&"--no-signing".to_owned()),
            "the signed-docs multiplier left a Go node unsigned: {signed:?}"
        );
    }

    /// A Go node runs on the store its config names; one naming none keeps
    /// the harness's in-memory default.
    #[test]
    fn a_go_node_keeps_the_store_its_config_names() {
        let go = |config: Option<&str>| {
            let options = StartOptions {
                binary: ProcessBinary::Go,
                start: crate::nodes::ProcessStart {
                    config: config.map(str::to_owned),
                    ..Default::default()
                },
                ..Default::default()
            };
            super::go_args(&options, std::path::Path::new("/tmp/go-node"))
        };
        let named = go(Some("datastore:\n  store: badger\n"));
        assert!(!named.contains(&"--store".to_owned()), "{named:?}");
        let unnamed = go(None);
        let at = unnamed
            .iter()
            .position(|arg| arg == "--store")
            .expect("a default store");
        assert_eq!(unnamed[at + 1], "memory", "{unnamed:?}");
    }
}
