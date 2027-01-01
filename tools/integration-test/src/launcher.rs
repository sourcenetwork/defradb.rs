//! Start a DefraDB binary in its own process, wait for its HTTP API and keep
//! the log it writes while the test runs.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use regolith::sync::Atom;

const DEFAULT_READY_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
const READY_MARKER: &str = "Providing HTTP API at ";
const WAIT_POLL: Duration = Duration::from_millis(20);
const LOG_TAIL_LINES: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the node process failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("the node exited with {status} before it was ready:\n{log}")]
    Exited {
        status: std::process::ExitStatus,
        log: String,
    },
    #[error("the node did not print {marker:?} after {timeout:?}:\n{log}")]
    NotReady {
        marker: String,
        timeout: Duration,
        log: String,
    },
    #[error("the node's ready line {line:?} names no URL")]
    MissingUrl { line: String },
    #[error("the node log did not contain {pattern:?} after {timeout:?}:\n{log}")]
    LogTimeout {
        pattern: String,
        timeout: Duration,
        log: String,
    },
    #[error("the node process did not stop after {0:?}")]
    StopTimeout(Duration),
}

/// How to start one node binary. The caller owns the data directory, so a
/// restart keeps whatever the previous process wrote there -- unless the spec
/// runs on the memory store, where each start comes back empty.
///
/// [`ProcessSpec::defradb`] passes `--store memory`, so a restart of that spec
/// starts an empty node whatever the data directory holds. A persistent
/// restart needs the `--store` value changed in [`ProcessSpec::args`] itself:
/// adding a second `--store` argument is refused, not overridden.
#[derive(Clone, Debug)]
pub struct ProcessSpec {
    pub binary: PathBuf,
    pub working_dir: Option<PathBuf>,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub ready_marker: String,
    pub ready_timeout: Duration,
    pub shutdown_timeout: Duration,
}

impl ProcessSpec {
    pub fn new(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary: binary.into(),
            working_dir: None,
            args: Vec::new(),
            env: vec![
                ("RUST_LOG".to_owned(), "info".to_owned()),
                ("DEFRA_LOG_FORMAT".to_owned(), "text".to_owned()),
            ],
            ready_marker: READY_MARKER.to_owned(),
            ready_timeout: DEFAULT_READY_TIMEOUT,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
        }
    }

    /// A `defradb start` command on `rootdir`, binding an OS-picked HTTP port,
    /// running its workers unpinned and leaving P2P, encryption, signing and
    /// searchable encryption off. As with `--store`, adding a second
    /// `--worker-placement` argument is refused.
    pub fn defradb(binary: impl Into<PathBuf>, rootdir: impl AsRef<Path>) -> Self {
        let rootdir = rootdir.as_ref().display().to_string();
        let mut spec = Self::new(binary);
        spec.args.extend([
            "--rootdir".to_owned(),
            rootdir,
            "--no-log-color".to_owned(),
            "--no-telemetry".to_owned(),
            "start".to_owned(),
            "--url".to_owned(),
            "127.0.0.1:0".to_owned(),
            "--store".to_owned(),
            "memory".to_owned(),
            "--no-p2p".to_owned(),
            "--no-keyring".to_owned(),
            "--no-encryption".to_owned(),
            "--no-signing".to_owned(),
            "--no-searchable-encryption".to_owned(),
        ]);
        spec.args
            .extend(crate::placement::UNPINNED_START.map(str::to_owned));
        spec.env
            .push(("DEFRA_DEVELOPMENT".to_owned(), "false".to_owned()));
        spec
    }

    #[must_use]
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    #[must_use]
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        let key = key.into();
        let value = value.into();
        match self.env.iter_mut().find(|(existing, _)| existing == &key) {
            Some((_, current)) => *current = value,
            None => self.env.push((key, value)),
        }
        self
    }

    pub fn start(&self) -> crate::Result<LaunchedProcess> {
        self.start_with_log(ProcessLog::default())
            .map_err(Into::into)
    }

    fn start_with_log(&self, log: ProcessLog) -> std::result::Result<LaunchedProcess, Error> {
        let mut command = Command::new(&self.binary);
        command
            .args(&self.args)
            .envs(self.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &self.working_dir {
            command.current_dir(dir);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(Error::Io)?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let mut process = ChildGuard::new(child);
        let readers = vec![capture(stdout, log.clone()), capture(stderr, log.clone())];

        let deadline = Instant::now() + self.ready_timeout;
        loop {
            let status = match process.try_wait() {
                Ok(status) => status,
                Err(error) => {
                    drop(process);
                    join_readers(readers);
                    return Err(Error::Io(error));
                }
            };
            if let Some(status) = status {
                drop(process);
                join_readers(readers);
                return Err(Error::Exited {
                    status,
                    log: log.text(),
                });
            }
            if let Some(line) = log.line_containing(&self.ready_marker) {
                let Some(url) = ready_url(&line, &self.ready_marker) else {
                    drop(process);
                    join_readers(readers);
                    return Err(Error::MissingUrl { line });
                };
                return Ok(LaunchedProcess {
                    spec: self.clone(),
                    child: process.into_child(),
                    url,
                    log,
                    readers: Some(readers),
                });
            }
            if Instant::now() >= deadline {
                drop(process);
                join_readers(readers);
                return Err(Error::NotReady {
                    marker: self.ready_marker.clone(),
                    timeout: self.ready_timeout,
                    log: log.text(),
                });
            }
            std::thread::sleep(WAIT_POLL);
        }
    }
}

/// A node binary running in its own process. Dropping it kills the process.
pub struct LaunchedProcess {
    spec: ProcessSpec,
    child: Child,
    url: String,
    log: ProcessLog,
    readers: Option<Vec<JoinHandle<()>>>,
}

impl LaunchedProcess {
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn log(&self) -> ProcessLog {
        self.log.clone()
    }

    pub fn wait_for_log(&self, pattern: &str, timeout: Duration) -> crate::Result<String> {
        self.log.wait_for(pattern, timeout)
    }

    pub fn restart(&mut self) -> crate::Result<()> {
        self.stop_inner().map_err(crate::Error::from)?;
        self.log.clear();
        let mut spec = self.spec.clone();
        replace_arg_value(&mut spec.args, "--url", bare_address(&self.url));
        *self = spec
            .start_with_log(self.log.clone())
            .map_err(crate::Error::from)?;
        Ok(())
    }

    pub fn stop(&mut self) -> crate::Result<()> {
        self.stop_inner().map_err(Into::into)
    }

    fn stop_inner(&mut self) -> std::result::Result<(), Error> {
        if self.child.try_wait()?.is_some() {
            kill_process_tree(&mut self.child);
            self.join_readers();
            return Ok(());
        }
        terminate(&mut self.child);
        let deadline = Instant::now() + self.spec.shutdown_timeout;
        loop {
            if self.child.try_wait()?.is_some() {
                kill_process_tree(&mut self.child);
                self.join_readers();
                return Ok(());
            }
            if Instant::now() >= deadline {
                kill_process_tree(&mut self.child);
                self.join_readers();
                return Err(Error::StopTimeout(self.spec.shutdown_timeout));
            }
            std::thread::sleep(WAIT_POLL);
        }
    }

    fn join_readers(&mut self) {
        if let Some(readers) = self.readers.take() {
            join_readers(readers);
        }
    }
}

impl Drop for LaunchedProcess {
    fn drop(&mut self) {
        // `stop_inner` already signalled the group and reaped the child, and it
        // is the only place that takes `readers`. Signalling the group again
        // would name a pid the OS may have handed to someone else, including
        // the node a `restart()` just started, so a stopped process is left
        // alone: its group was killed while the pid was still ours.
        if self.readers.is_none() {
            return;
        }
        kill_process_tree(&mut self.child);
        self.join_readers();
    }
}

/// The complete stdout and stderr a node process has written so far.
#[derive(Clone, Debug, Default)]
pub struct ProcessLog(Arc<Atom<Option<Arc<Line>>>>);

#[derive(Debug)]
struct Line {
    text: String,
    previous: Option<Arc<Line>>,
}

impl Drop for Line {
    fn drop(&mut self) {
        let mut current = self.previous.take();
        while let Some(line) = current {
            match Arc::try_unwrap(line) {
                Ok(mut line) => current = line.previous.take(),
                Err(shared) => {
                    drop(shared);
                    break;
                }
            }
        }
    }
}

impl ProcessLog {
    pub fn text(&self) -> String {
        let mut lines = Vec::new();
        let mut current = self.0.load_clone();
        while let Some(line) = current {
            lines.push(line.text.clone());
            current = line.previous.clone();
        }
        let mut text = String::new();
        for line in lines.into_iter().rev() {
            text.push_str(&line);
            text.push('\n');
        }
        text
    }

    pub fn wait_for(&self, pattern: &str, timeout: Duration) -> crate::Result<String> {
        self.wait_for_inner(pattern, timeout).map_err(Into::into)
    }

    fn wait_for_inner(
        &self,
        pattern: &str,
        timeout: Duration,
    ) -> std::result::Result<String, Error> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(line) = self.line_containing(pattern) {
                return Ok(line);
            }
            if Instant::now() >= deadline {
                return Err(Error::LogTimeout {
                    pattern: pattern.to_owned(),
                    timeout,
                    log: self.tail(LOG_TAIL_LINES),
                });
            }
            std::thread::sleep(WAIT_POLL);
        }
    }

    fn push_line(&self, line: String) {
        let line = Arc::new(line);
        self.0.rcu(|previous| {
            Some(Arc::new(Line {
                text: line.as_ref().clone(),
                previous: previous.clone(),
            }))
        });
    }

    fn clear(&self) {
        self.0.store(None);
    }

    fn line_containing(&self, pattern: &str) -> Option<String> {
        let mut found = None;
        let mut current = self.0.load_clone();
        while let Some(line) = current {
            if line.text.contains(pattern) {
                found = Some(line.text.clone());
            }
            current = line.previous.clone();
        }
        found
    }

    fn tail(&self, limit: usize) -> String {
        let mut lines = Vec::new();
        let mut current = self.0.load_clone();
        while let Some(line) = current {
            if lines.len() == limit {
                break;
            }
            lines.push(line.text.clone());
            current = line.previous.clone();
        }
        let mut text = String::new();
        for line in lines.into_iter().rev() {
            text.push_str(&line);
            text.push('\n');
        }
        text
    }
}

fn capture<R>(reader: R, log: ProcessLog) -> JoinHandle<()>
where
    R: Read + Send + 'static,
{
    std::thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            match reader.read_until(b'\n', &mut bytes) {
                Ok(0) => break,
                Ok(_) => {
                    while bytes
                        .last()
                        .is_some_and(|byte| matches!(*byte, b'\n' | b'\r'))
                    {
                        bytes.pop();
                    }
                    log.push_line(String::from_utf8_lossy(&bytes).into_owned());
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    })
}

fn ready_url(line: &str, marker: &str) -> Option<String> {
    let rest = line
        .find(marker)
        .map(|start| &line[start + marker.len()..])?;
    let rest = rest.trim_start();
    let end = rest
        .find(|character: char| character.is_whitespace() || matches!(character, '"' | ',' | '}'))
        .unwrap_or(rest.len());
    let url = &rest[..end];
    (url.starts_with("http://") || url.starts_with("https://")).then(|| url.to_owned())
}

fn bare_address(url: &str) -> &str {
    url.strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url)
        .trim_end_matches('/')
}

fn replace_arg_value(args: &mut [String], name: &str, value: &str) {
    if let Some(index) = args.iter().position(|arg| arg == name) {
        if let Some(arg) = args.get_mut(index + 1) {
            *arg = value.to_owned();
        }
    }
}

fn join_readers(readers: Vec<JoinHandle<()>>) {
    for reader in readers {
        let _ = reader.join();
    }
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.0.as_mut().expect("guarded child").try_wait()
    }

    fn into_child(mut self) -> Child {
        self.0.take().expect("guarded child")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            kill_process_tree(child);
        }
    }
}

#[cfg(unix)]
fn terminate(child: &mut Child) {
    // SAFETY: kill(2) takes no pointers. The child owns process group `pid`,
    // so a negative pid signals the child and every descendant in that group.
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGTERM);
    }
}

#[cfg(not(unix))]
fn terminate(child: &mut Child) {
    let _ = child.kill();
}

#[cfg(unix)]
pub(crate) fn kill_process_tree(child: &mut Child) {
    // SAFETY: kill(2) takes no pointers. A negative pid targets the process
    // group created for this child, including descendants that inherited its
    // output pipes.
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    let _ = child.wait();
}

#[cfg(not(unix))]
pub(crate) fn kill_process_tree(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::{bare_address, ready_url};
    use std::sync::Arc;
    use std::time::Duration;
    use std::time::Instant;

    #[test]
    fn reads_the_bound_address_from_the_ready_line() {
        let line = "INF node Providing HTTP API at http://127.0.0.1:58132 ExplorerEnabled=true";
        assert_eq!(
            ready_url(line, super::READY_MARKER).as_deref(),
            Some("http://127.0.0.1:58132")
        );
    }

    #[test]
    fn a_custom_ready_line_still_names_a_url() {
        let line = "listening on http://127.0.0.1:9000 now";
        assert_eq!(
            ready_url(line, "listening on ").as_deref(),
            Some("http://127.0.0.1:9000")
        );
    }

    #[test]
    fn reads_the_url_from_a_json_ready_line() {
        let line = r#"{"fields":{"message":"Providing HTTP API at http://127.0.0.1:9000"},"target":"defra_http::server"}"#;
        assert_eq!(
            ready_url(line, super::READY_MARKER).as_deref(),
            Some("http://127.0.0.1:9000")
        );
    }

    #[test]
    fn strips_the_scheme_for_the_cli() {
        assert_eq!(bare_address("http://127.0.0.1:9000"), "127.0.0.1:9000");
        assert_eq!(bare_address("https://127.0.0.1:9000/"), "127.0.0.1:9000");
    }

    #[cfg(unix)]
    #[test]
    fn failed_start_reaps_the_child() {
        let root = tempfile::tempdir().expect("temporary root");
        let pid_path = root.path().join("pid");
        let mut spec = super::ProcessSpec::new("/bin/sh");
        spec = spec.arg("-c").arg(format!(
            "echo $$ > {}; while :; do sleep 1; done",
            pid_path.display()
        ));
        spec.ready_timeout = Duration::from_millis(500);

        assert!(spec.start().is_err());

        let pid: libc::pid_t = std::fs::read_to_string(pid_path)
            .expect("child pid")
            .trim()
            .parse()
            .expect("numeric child pid");
        // SAFETY: kill(2) takes no pointers; signal 0 only checks for the pid.
        let alive = unsafe { libc::kill(pid, 0) == 0 };
        assert!(!alive, "the failed start left process {pid} running");
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_output_does_not_stop_capture() {
        let mut spec = super::ProcessSpec::new("/bin/sh");
        spec = spec
            .arg("-c")
            .arg("printf '\\377\\nProviding HTTP API at http://127.0.0.1:1 ready\\n'; sleep 2");
        spec.ready_timeout = Duration::from_secs(2);

        let process = spec.start().expect("ready line after invalid UTF-8");
        assert_eq!(process.url(), "http://127.0.0.1:1");
    }

    #[cfg(unix)]
    #[test]
    fn restart_does_not_return_the_previous_ready_line() {
        let root = tempfile::tempdir().expect("temporary root");
        let started = root.path().join("started");
        let command = format!(
            "if [ ! -e '{started}' ]; then touch '{started}'; \
             echo 'Providing HTTP API at http://127.0.0.1:1'; \
             while :; do sleep 1; done; fi; exit 7",
            started = started.display()
        );
        let mut spec = super::ProcessSpec::new("/bin/sh");
        spec = spec.arg("-c").arg(command);
        spec.ready_timeout = Duration::from_secs(2);

        let mut process = spec.start().expect("first process becomes ready");
        assert!(process.restart().is_err());
    }

    #[test]
    fn a_long_log_chain_is_reclaimed_iteratively() {
        let mut head = None;
        let mut shared = None;
        for index in 0..50_000 {
            let line = Arc::new(super::Line {
                text: index.to_string(),
                previous: head,
            });
            if index == 25_000 {
                shared = Some(Arc::clone(&line));
            }
            head = Some(line);
        }
        drop(head);
        drop(shared);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_start_does_not_wait_for_a_descendant_holding_pipes() {
        let mut spec = super::ProcessSpec::new("/bin/sh");
        spec = spec.arg("-c").arg("sleep 5 & exit 7");
        spec.ready_timeout = Duration::from_millis(100);

        let started = Instant::now();
        assert!(spec.start().is_err());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "cleanup waited for the descendant: {:?}",
            started.elapsed()
        );
    }
}
