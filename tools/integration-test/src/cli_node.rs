//! A Rust node run as the `defradb start` process of the CLI binary, so a
//! scenario reaches the server, the P2P setup and the flag handling that
//! binary runs, not the harness's embedded copy of them.
//!
//! The node binds `127.0.0.1:0` for HTTP and logs the address it got; a
//! thread reads its log and sends it on a channel, so nothing polls. That
//! line is INFO, so the node runs with `RUST_LOG` set to its own level plus
//! INFO for the server's target: whatever level the node logs at, the line
//! is written.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use kovan_channel::RecvDeadline;
use tempfile::TempDir;

/// The line the HTTP server logs with the address it bound.
const READY: &str = "Providing HTTP API at ";
const READY_TIMEOUT: Duration = Duration::from_secs(30);
/// The target of the ready line (`defra_http::server`).
const READY_TARGET: &str = "defra_http::server";

/// How a CLI node starts: `defradb start <start_args>` on a fresh rootdir,
/// holding `config` as its `config.yaml` when set.
#[derive(Clone, Debug, Default)]
pub struct CliLaunch {
    pub start_args: Vec<String>,
    pub config: Option<String>,
    /// Name the harness's hub: neither the flags nor the config name one.
    pub default_hub: bool,
    /// Bind a pinc port the OS picks: neither the flags nor the config name
    /// one, and the test does not keep `defradb start`'s 9171.
    pub any_port: bool,
    /// Run on an in-memory store: neither the flags nor the config name one.
    pub default_store: bool,
    /// The level the node logs at, as a tracing directive.
    pub log_level: &'static str,
}

impl CliLaunch {
    /// The arguments `defradb` runs with on `root`, naming `hub` when
    /// `default_hub` says.
    pub fn args(&self, root: &str, hub: &str) -> Vec<String> {
        let mut args: Vec<String> = [
            "--rootdir",
            root,
            "--url",
            "127.0.0.1:0",
            "--no-keyring",
            "--no-telemetry",
            "--log-format",
            "text",
            "--log-output",
            "stderr",
            "--no-log-color",
            "start",
        ]
        .map(str::to_owned)
        .into();
        if self.default_store {
            args.extend(["--store".to_owned(), "memory".to_owned()]);
        }
        if self.default_hub {
            args.extend(["--pinc-hubs".to_owned(), hub.to_owned()]);
        }
        if self.any_port {
            args.extend(["--pinc-bind-port".to_owned(), "0".to_owned()]);
        }
        args.extend(self.start_args.iter().cloned());
        args
    }
}

/// A running `defradb start` process, killed when dropped; its rootdir goes
/// with it, so a restart starts it afresh.
pub struct CliNode {
    child: Child,
    url: String,
    _root: TempDir,
}

impl Drop for CliNode {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What the log thread sends: each line until the ready one, then the URL.
enum Log {
    Line(String),
    Ready(String),
}

impl CliNode {
    /// Starts `defradb start` as `launch` says, with `hub` as the harness's
    /// hub, and waits for its HTTP API.
    pub fn start(launch: &CliLaunch, hub: &str) -> crate::Result<Self> {
        let binary = crate::rust_binary();
        if !binary.is_file() {
            return Err(crate::Error::operation(format!(
                "a CLI node runs {}: build it with `cargo build -p cli`, or set \
                 DEFRA_RUST_BINARY",
                binary.display()
            )));
        }
        let root = tempfile::tempdir()
            .map_err(|e| crate::Error::operation(format!("could not make the rootdir: {e}")))?;
        if let Some(config) = &launch.config {
            std::fs::write(root.path().join("config.yaml"), config).map_err(|e| {
                crate::Error::operation(format!("could not write config.yaml: {e}"))
            })?;
        }
        let rootdir = root.path().to_string_lossy();
        let mut child = Command::new(&binary)
            .args(launch.args(&rootdir, hub))
            // `RUST_LOG` takes the place of the node's level (`cli::logging`),
            // so it carries that level along with the ready line's target.
            .env(
                "RUST_LOG",
                format!("{},{READY_TARGET}=info", launch.log_level),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| crate::Error::operation(format!("could not start defradb: {e}")))?;
        let stderr = child.stderr.take().expect("piped stderr");
        let (sender, log) = kovan_channel::unbounded();
        // Reads the log to its end, so the process never blocks on a full
        // pipe; the channel closes when the process's stderr does.
        std::thread::spawn(move || read_log(stderr, &sender));
        let deadline = Instant::now() + READY_TIMEOUT;
        let mut text = String::new();
        let failure = loop {
            match log.recv_deadline(deadline) {
                RecvDeadline::Msg(Log::Ready(url)) => {
                    return Ok(Self {
                        child,
                        url,
                        _root: root,
                    })
                }
                RecvDeadline::Msg(Log::Line(line)) => {
                    text.push_str(&line);
                    text.push('\n');
                }
                RecvDeadline::Timeout => {
                    break format!("did not serve HTTP within {READY_TIMEOUT:?}")
                }
                RecvDeadline::Disconnected => break "exited before serving HTTP".to_owned(),
            }
        };
        let _ = child.kill();
        let _ = child.wait();
        Err(crate::Error::operation(format!(
            "defradb start {failure}:\n{text}"
        )))
    }

    pub fn url(&self) -> &str {
        &self.url
    }
}

/// Sends the node's log line by line until its ready line, then that line's
/// URL, and drains the rest.
fn read_log(stderr: impl Read, log: &kovan_channel::unbounded::Sender<Log>) {
    let mut ready = false;
    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
        if ready {
            continue;
        }
        let url = line
            .split_once(READY)
            .and_then(|(_, url)| url.split_whitespace().next());
        match url {
            Some(url) => {
                ready = true;
                log.send(Log::Ready(url.to_owned()));
            }
            None => log.send(Log::Line(line)),
        }
    }
}
