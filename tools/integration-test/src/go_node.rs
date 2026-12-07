//! A Go `defradb` node run as a child process on a port it picks itself.
//!
//! The node binds `127.0.0.1:0` and logs the address it got, so no port is
//! chosen for it and nothing can take that port before it binds.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

const READY: &str = "Providing HTTP API at ";
const READY_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum GoNodeError {
    #[error("could not prepare the Go node: {0}")]
    Setup(#[from] std::io::Error),
    #[error("Go node exited with {status} before it was ready:\n{log}")]
    Exited {
        status: std::process::ExitStatus,
        log: String,
    },
    #[error("Go node was not ready after {READY_TIMEOUT:?}:\n{log}")]
    NotReady { log: String },
    #[error("could not add the Go node's identity to its keyring:\n{output}")]
    Keyring { output: String },
}

/// How a Go node starts: with P2P on when `p2p` says, listening on
/// `p2p_addr` (the binary's own default when unset), its data in `dir`
/// (else in memory), node access control on when `nac` says, owned by the
/// client identity whose private key (hex) is `identity`, the node identity
/// `node_key` names, signing on when `signing` says, and searchable
/// encryption on with `se_key`.
#[derive(Clone, Debug, Default)]
pub struct GoOptions {
    pub p2p: bool,
    pub p2p_addr: Option<String>,
    pub dir: Option<PathBuf>,
    pub nac: bool,
    pub identity: Option<String>,
    pub node_key: Option<NodeKey>,
    pub signing: bool,
    pub se_key: Option<[u8; 32]>,
    /// The private directory used by the action-listing fixture.
    pub action_gate_dir: Option<PathBuf>,
    /// `--development`, which a purge needs.
    pub development: bool,
    /// Keep the keyring on even with no key to add first.
    pub keyring: bool,
    /// More `start` flags, such as `--document-acp-type`.
    pub extra_args: Vec<String>,
}

/// A node identity's private key as Go's keyring stores it under
/// `node-identity-key`: `<key type>:<raw key>`.
#[derive(Clone, Debug)]
pub struct NodeKey {
    pub key_type: &'static str,
    pub raw: Vec<u8>,
}

/// The secret the test keyrings are locked with.
const KEYRING_SECRET: &str = "testo-keyring-secret";

/// A running Go node, killed when dropped.
pub struct GoNode {
    _process: Process,
    api_url: String,
    log_path: PathBuf,
    _root: TempDir,
}

/// The node's process, killed when dropped, so a failed start leaves nothing
/// running.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl GoNode {
    /// Start `binary` as `options` say and wait for its HTTP API.
    pub fn start(binary: &Path, options: &GoOptions) -> crate::Result<Self> {
        let root = tempfile::tempdir().map_err(GoNodeError::Setup)?;
        let log_path = root.path().join("node.log");
        let log = File::create(&log_path).map_err(GoNodeError::Setup)?;
        let data = match &options.dir {
            Some(dir) => dir.clone(),
            None => root.path().join("data"),
        };
        let store = match options.dir {
            Some(_) => "badger",
            None => "memory",
        };
        let p2p = match (options.p2p, &options.p2p_addr) {
            (false, _) => vec!["--no-p2p".to_owned()],
            (true, Some(address)) => vec!["--p2paddr".to_owned(), address.clone()],
            (true, None) => Vec::new(),
        };
        let mut command = Command::new(binary);
        if let Some(dir) = &options.action_gate_dir {
            command.env("DEFRA_TEST_ACTION_GATE", dir);
        }
        command.arg("--rootdir").arg(&data).args([
            "--no-log-color",
            "start",
            "--url",
            "127.0.0.1:0",
        ]);
        // The node reads its identity and its searchable-encryption key from
        // its keyring, so they go there first and the keyring stays on.
        let mut keys = Vec::new();
        if let Some(key) = &options.node_key {
            let mut stored = format!("{}:", key.key_type).into_bytes();
            stored.extend_from_slice(&key.raw);
            keys.push(("node-identity-key", stored));
        }
        if let Some(key) = options.se_key {
            keys.push(("searchable-encryption-key", key.to_vec()));
        }
        for (name, key) in &keys {
            add_key(binary, &data, name, key)?;
        }
        if options.development {
            command.arg("--development");
        }
        command.args(&options.extra_args);
        if keys.is_empty() && !options.keyring {
            command.arg("--no-keyring");
        } else {
            command.env("DEFRA_KEYRING_SECRET", KEYRING_SECRET);
        }
        command
            .args(["--store", store, "--no-telemetry"])
            .args(p2p)
            // Encryption and signing are off, as backbone's TestCluster
            // started Go nodes, unless the node signs or the signed-docs
            // multiplier turns signing on; searchable encryption is on when
            // the node has its key.
            .arg("--no-encryption");
        if options.se_key.is_none() {
            command.arg("--no-searchable-encryption");
        }
        if !options.signing && !signed_docs(std::env::var("DEFRA_MULTIPLIERS").ok().as_deref()) {
            command.arg("--no-signing");
        }
        if options.nac {
            command.arg("--node-acp-enable");
            if let Some(key) = &options.identity {
                command.args(["--identity", key]);
            }
        }
        let mut process = Process(
            command
                .stdin(Stdio::null())
                .stdout(log.try_clone().map_err(GoNodeError::Setup)?)
                .stderr(log)
                .spawn()
                .map_err(GoNodeError::Setup)?,
        );

        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let log = std::fs::read(&log_path).map_err(GoNodeError::Setup)?;
            let text = String::from_utf8_lossy(&log).into_owned();
            if let Some(api_url) = ready_url(&text) {
                return Ok(Self {
                    _process: process,
                    api_url,
                    log_path,
                    _root: root,
                });
            }
            if let Some(status) = process.0.try_wait().map_err(GoNodeError::Setup)? {
                return Err(GoNodeError::Exited { status, log: text }.into());
            }
            if Instant::now() >= deadline {
                return Err(GoNodeError::NotReady { log: text }.into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn api_url(&self) -> &str {
        &self.api_url
    }

    /// How many times the node has said it serves HTTP.
    pub fn ready_count(&self) -> Result<usize, GoNodeError> {
        let log = std::fs::read(&self.log_path)?;
        Ok(String::from_utf8_lossy(&log).matches(READY).count())
    }

    /// Waits for the node to serve HTTP again after `seen` ready lines, as a
    /// purge's restart does, and returns the URL it serves at.
    pub fn wait_restarted(&self, seen: usize) -> Result<String, GoNodeError> {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let text = String::from_utf8_lossy(&std::fs::read(&self.log_path)?).into_owned();
            let restarted = text
                .match_indices(READY)
                .nth(seen)
                .and_then(|(at, _)| ready_url(&text[at..]));
            if let Some(url) = restarted {
                return Ok(url);
            }
            if Instant::now() >= deadline {
                return Err(GoNodeError::NotReady { log: text });
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Store `key` under `name` in the keyring of the node rooted at `data`, as
/// `defradb keyring add` stores an external key.
fn add_key(binary: &Path, data: &Path, name: &str, key: &[u8]) -> Result<(), GoNodeError> {
    let output = Command::new(binary)
        .arg("--rootdir")
        .arg(data)
        .args(["keyring", "add", name, &hex::encode(key)])
        .env("DEFRA_KEYRING_SECRET", KEYRING_SECRET)
        .stdin(Stdio::null())
        .output()?;
    match output.status.success() {
        true => Ok(()),
        false => Err(GoNodeError::Keyring {
            output: String::from_utf8_lossy(&output.stderr).into_owned(),
        }),
    }
}

/// Whether `DEFRA_MULTIPLIERS` names the `signed-docs` multiplier, which
/// turns signing on, as backbone's `TestCluster` did.
fn signed_docs(multipliers: Option<&str>) -> bool {
    multipliers.is_some_and(|list| list.split(',').any(|m| m.trim() == "signed-docs"))
}

/// The API URL from the node's ready line, once the whole line is written.
fn ready_url(log: &str) -> Option<String> {
    let rest = &log[log.find(READY)? + READY.len()..];
    let line = &rest[..rest.find('\n')?];
    Some(line.split_whitespace().next()?.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{ready_url, signed_docs};

    #[test]
    fn reads_the_bound_address_from_the_ready_line() {
        let log = "INF cli Starting DefraDB\n\
                   INF node Providing HTTP API at http://127.0.0.1:58132 ExplorerEnabled=true\n";
        assert_eq!(ready_url(log).as_deref(), Some("http://127.0.0.1:58132"));
    }

    #[test]
    fn waits_for_the_ready_line_to_finish() {
        assert_eq!(
            ready_url("INF node Providing HTTP API at http://127.0.0.1:58"),
            None
        );
        assert_eq!(ready_url("INF cli Starting DefraDB\n"), None);
    }

    #[test]
    fn signs_only_under_the_signed_docs_multiplier() {
        assert!(signed_docs(Some("signed-docs")));
        assert!(signed_docs(Some("foo, signed-docs")));
        assert!(!signed_docs(Some("foo")));
        assert!(!signed_docs(None));
    }
}
