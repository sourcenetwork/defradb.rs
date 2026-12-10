use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rapidhash::fast::RandomState;
use regex::Regex;
use regolith::sync::{Atom, HopscotchMap, Notify};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::task::JoinHandle;

use crate::error::{err, Result, WrapErr};

/// How long the tail waits before it looks again for a file that is not
/// there yet, or for bytes past the end of the file. A file is polled: no
/// portable signal says another process appended to it.
const TAIL_POLL: Duration = Duration::from_millis(10);

/// A named log pattern for event-driven test verification.
pub struct NamedPattern {
    pub name: &'static str,
    pub regex: Regex,
}

/// What the tail has read so far. The tail task is the only writer; every
/// change is followed by `changed`, which waiters sleep on.
struct Observed {
    ready: AtomicBool,
    /// The first line that matched each named pattern.
    seen: HopscotchMap<String, String, RandomState>,
    errors: AtomicU64,
    last_error: Atom<String>,
    closed: AtomicBool,
    changed: Notify,
}

impl Observed {
    fn new() -> Self {
        Self {
            ready: AtomicBool::new(false),
            seen: HopscotchMap::with_hasher(RandomState::default()),
            errors: AtomicU64::new(0),
            last_error: Atom::new(String::new()),
            closed: AtomicBool::new(false),
            changed: Notify::new(),
        }
    }
}

/// Tails a node's stdout.log and records what it matches.
///
/// Generic over any component — the `ready_pattern` and `named_patterns`
/// are supplied by the consuming harness.
pub struct LogTracker {
    observed: Arc<Observed>,
    task: JoinHandle<()>,
}

impl LogTracker {
    /// Create an empty placeholder (no background task).
    pub fn empty() -> Self {
        let observed = Arc::new(Observed::new());
        // A placeholder tails no file: nothing can record a match, so a wait
        // for one ends at once rather than at its deadline.
        observed.closed.store(true, Ordering::Release);
        Self {
            observed,
            task: tokio::spawn(async {}),
        }
    }

    /// Start tailing `log_path`, matching the ready pattern and any named patterns.
    ///
    /// `ready_pattern` is a substring match (e.g., `"Providing HTTP API at"` for defra).
    pub fn start(
        log_path: PathBuf,
        ready_pattern: &str,
        named_patterns: Vec<NamedPattern>,
    ) -> Self {
        let observed = Arc::new(Observed::new());
        let tail = Arc::clone(&observed);
        let ready_pattern = ready_pattern.to_string();

        let task = tokio::spawn(async move {
            if let Err(e) = tail_loop(log_path, &ready_pattern, named_patterns, &tail).await {
                tracing::warn!("log tracker stopped: {}", e);
            }
            tail.closed.store(true, Ordering::Release);
            tail.changed.notify_waiters();
        });

        Self { observed, task }
    }

    /// Wait for the ready line or timeout. An `ERROR` line read while waiting
    /// fails the wait.
    pub async fn wait_for_ready(&self, timeout: Duration) -> Result<()> {
        let observed = &self.observed;
        let wait = async {
            loop {
                let changed = observed.changed.notified();
                // The tail stores an error before readiness, so reading ready
                // first makes this one errors load see every startup error.
                let ready = observed.ready.load(Ordering::Acquire);
                let errors = observed.errors.load(Ordering::Acquire);
                if errors > 0 {
                    return Err(err!("node error: {}", observed.last_error.load_clone()));
                }
                if ready {
                    return Ok(());
                }
                if observed.closed.load(Ordering::Acquire) {
                    // The tail stores an error before readiness and closes
                    // after both, so re-check what it recorded before taking
                    // the closure as the answer: a tail that recorded
                    // readiness and then failed read here is still a ready
                    // node, exactly as it is for a waiter that starts later.
                    let errors = observed.errors.load(Ordering::Acquire);
                    if errors > 0 {
                        return Err(err!("node error: {}", observed.last_error.load_clone()));
                    }
                    if observed.ready.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    return Err(err!("log tracker closed"));
                }
                changed.await;
            }
        };

        match tokio::time::timeout(timeout, wait).await {
            Ok(inner) => inner,
            Err(_) => Err(err!("timed out waiting for node ready")),
        }
    }

    /// Wait for a named pattern to match, returning the matched line.
    ///
    /// If the pattern was already matched before this call, returns immediately.
    pub async fn wait_for_pattern(&self, name: &str, timeout: Duration) -> Result<String> {
        let observed = &self.observed;
        let wait = async {
            loop {
                let changed = observed.changed.notified();
                if let Some(line) = observed.seen.get(name) {
                    return Ok(line);
                }
                if observed.closed.load(Ordering::Acquire) {
                    // The tail may have recorded the match and failed between
                    // this waiter's readiness read and its closure read, so
                    // recheck the record before reporting the closure.
                    return observed
                        .seen
                        .get(name)
                        .ok_or_else(|| err!("log tracker closed"));
                }
                changed.await;
            }
        };

        match tokio::time::timeout(timeout, wait).await {
            Ok(inner) => inner,
            Err(_) => Err(err!("timed out waiting for pattern '{}'", name)),
        }
    }
}

impl Drop for LogTracker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn tail_loop(
    log_path: PathBuf,
    ready_pattern: &str,
    named_patterns: Vec<NamedPattern>,
    observed: &Observed,
) -> Result<()> {
    while !log_path.exists() {
        tokio::time::sleep(TAIL_POLL).await;
    }

    let file = tokio::fs::File::open(&log_path)
        .await
        .wrap_err_with(|| format!("failed to open {}", log_path.display()))?;

    let mut reader = BufReader::new(file);
    // Bytes, decoded once the line is whole: a read can end inside a
    // character, and a log may carry bytes that are not UTF-8.
    let mut bytes = Vec::new();

    loop {
        let read = reader
            .read_until(b'\n', &mut bytes)
            .await
            .wrap_err("error reading log")?;
        if read == 0 {
            tokio::time::sleep(TAIL_POLL).await;
            continue;
        }
        if bytes.last() != Some(&b'\n') {
            continue;
        }
        let line = String::from_utf8_lossy(&bytes);
        let mut changed = false;
        if records_error(&line) {
            observed.last_error.store(line.trim().to_string());
            observed.errors.fetch_add(1, Ordering::AcqRel);
            changed = true;
        }
        if line.contains(ready_pattern) {
            observed.ready.store(true, Ordering::Release);
            changed = true;
        }
        for pattern in &named_patterns {
            if pattern.regex.is_match(&line) {
                observed
                    .seen
                    .insert_if_absent(pattern.name.to_string(), line.trim().to_string());
                changed = true;
            }
        }
        if changed {
            observed.changed.notify_waiters();
        }
        bytes.clear();
    }
}

fn records_error(line: &str) -> bool {
    let trimmed = line.trim();
    if let Ok(entry) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return entry.get("level").and_then(serde_json::Value::as_str) == Some("ERROR");
    }
    trimmed == "ERROR"
        || trimmed.starts_with("ERROR ")
        || trimmed
            .split_whitespace()
            .any(|field| field == "ERROR" || field == "level=ERROR")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn readiness_is_remembered_before_a_waiter_subscribes() {
        let dir = crate::infra::TestRunDir::new(&std::env::temp_dir(), "DEFRA_LOG_TEST_KEEP")
            .expect("create isolated log directory");
        let path = dir.path().join("stdout.log");
        std::fs::write(&path, "server ready\n").expect("write readiness line");
        let tracker = LogTracker::start(
            path,
            "server ready",
            vec![NamedPattern {
                name: "readiness_seen",
                regex: Regex::new("server ready").unwrap(),
            }],
        );
        tracker
            .wait_for_pattern("readiness_seen", Duration::from_secs(2))
            .await
            .expect("tracker must consume the ready line before the wait");
        tracker
            .wait_for_ready(Duration::from_millis(100))
            .await
            .expect("readiness observed before subscription must remain visible");
    }

    #[tokio::test]
    async fn a_partial_line_is_retained_until_a_later_append_completes_it() {
        use std::io::Write;

        let dir = crate::infra::TestRunDir::new(&std::env::temp_dir(), "DEFRA_LOG_TEST_KEEP")
            .expect("create isolated log directory");
        let path = dir.path().join("stdout.log");
        std::fs::write(&path, "server rea").expect("write partial line");
        let tracker = LogTracker::start(path.clone(), "server ready", Vec::new());

        tokio::time::sleep(TAIL_POLL * 3).await;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open log for append");
        file.write_all(b"dy\n").expect("complete the line");

        tracker
            .wait_for_ready(Duration::from_secs(2))
            .await
            .expect("the completed line must trigger readiness");
    }

    #[tokio::test]
    async fn a_character_split_across_reads_and_bytes_that_are_not_utf8_are_read_through() {
        use std::io::Write;

        let dir = crate::infra::TestRunDir::new(&std::env::temp_dir(), "DEFRA_LOG_TEST_KEEP")
            .expect("create isolated log directory");
        let path = dir.path().join("stdout.log");
        std::fs::write(&path, b"\xff\xfe\nstarting caf\xc3").expect("write first bytes");
        let tracker = LogTracker::start(path.clone(), "server ready", Vec::new());

        tokio::time::sleep(TAIL_POLL * 3).await;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open log for append");
        file.write_all(b"\xa9\nserver ready\n")
            .expect("complete the character and log readiness");

        tracker
            .wait_for_ready(Duration::from_secs(2))
            .await
            .expect("the tracker must read on to the ready line");
    }

    #[tokio::test]
    async fn an_error_read_with_the_ready_line_fails_the_wait() {
        use std::io::Write;

        let dir = crate::infra::TestRunDir::new(&std::env::temp_dir(), "DEFRA_LOG_TEST_KEEP")
            .expect("create isolated log directory");
        let path = dir.path().join("stdout.log");
        std::fs::write(&path, "").expect("create log");
        let tracker = Arc::new(LogTracker::start(path.clone(), "server ready", Vec::new()));
        let waiter = Arc::clone(&tracker);
        let wait = tokio::spawn(async move { waiter.wait_for_ready(Duration::from_secs(2)).await });

        tokio::time::sleep(TAIL_POLL * 3).await;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open log for append");
        file.write_all(b"ERROR bind failed\nserver ready\n")
            .expect("append both lines");

        let outcome = wait.await.expect("wait task");
        let error = outcome.expect_err("an ERROR read while waiting must fail the wait");
        assert!(error.to_string().contains("ERROR bind failed"), "{error}");
    }

    #[tokio::test]
    async fn an_error_already_read_when_the_wait_starts_fails_it() {
        let dir = crate::infra::TestRunDir::new(&std::env::temp_dir(), "DEFRA_LOG_TEST_KEEP")
            .expect("create isolated log directory");
        let path = dir.path().join("stdout.log");
        std::fs::write(&path, "ERROR bind failed\nserver ready\n").expect("write startup log");
        let tracker = LogTracker::start(path, "server ready", Vec::new());

        let error = tracker
            .wait_for_ready(Duration::from_secs(2))
            .await
            .expect_err("an error read before the first poll must fail startup");
        assert!(error.to_string().contains("ERROR bind failed"), "{error}");
    }

    #[test]
    fn only_the_level_field_counts_as_an_error() {
        assert!(!records_error(
            "2026-12-08T10:00:00Z  INFO rootdir=/tmp/ERROR-fixtures ready"
        ));
        assert!(records_error("2026-12-08T10:00:00Z ERROR failed to bind"));
        assert!(records_error(
            r#"{"level":"ERROR","message":"failed to bind"}"#
        ));
        assert!(!records_error(
            r#"{"level":"INFO","message":"ERROR-fixtures"}"#
        ));
    }

    #[tokio::test]
    async fn an_error_and_ready_on_one_line_fail_the_wait() {
        use std::io::Write;

        let dir = crate::infra::TestRunDir::new(&std::env::temp_dir(), "DEFRA_LOG_TEST_KEEP")
            .expect("create isolated log directory");
        let path = dir.path().join("stdout.log");
        std::fs::write(&path, "").expect("create log");
        let tracker = Arc::new(LogTracker::start(path.clone(), "server ready", Vec::new()));
        let waiter = Arc::clone(&tracker);
        let wait = tokio::spawn(async move { waiter.wait_for_ready(Duration::from_secs(2)).await });

        tokio::time::sleep(TAIL_POLL * 3).await;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open log for append");
        file.write_all(b"ERROR bind failed; server ready\n")
            .expect("append both observations");

        let outcome = wait.await.expect("wait task");
        let error = outcome.expect_err("an ERROR read with readiness must fail the wait");
        assert!(error.to_string().contains("ERROR bind failed"), "{error}");
    }
}
