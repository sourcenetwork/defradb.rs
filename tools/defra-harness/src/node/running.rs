use std::path::PathBuf;
use std::time::Duration;

use crate::error::{Error, Result, WrapErr};

use super::{DefraNode, NodeConfig};
use crate::divergences::NodeKind;
use crate::observe::patterns::{self, NamedPattern};
use crate::observe::LogTracker;

/// A running DefraDB node with its process handle and log tracker.
pub struct RunningNode {
    pub name: String,
    pub api_url: String,
    pub http_addr: String,
    pub binary_path: PathBuf,
    pub process: crate::infra::ManagedProcess,
    pub log_tracker: LogTracker,
    pub rootdir: PathBuf,
    pub(crate) config: NodeConfig,
    pub(crate) kind: NodeKind,
}

/// Start a DefraDB node from config and wait for it to become ready.
pub async fn start_node(
    node: &dyn DefraNode,
    config: NodeConfig,
    ready_timeout: Duration,
) -> Result<RunningNode> {
    // Both CLIs accept `--url` as a global flag and take the last occurrence,
    // so an override would move the child off the port reserved for it while
    // `RunningNode` advertises the reserved one.
    if config
        .extra_args
        .iter()
        .any(|arg| arg == "--url" || arg.starts_with("--url="))
    {
        crate::error::bail!(
            "{} node {} must set NodeConfig.http_addr instead of passing --url in extra_args",
            node.kind(),
            config.name
        );
    }
    // Readiness is the ready line on stdout at INFO, so an override of either
    // hides it and the start waits out its deadline on a healthy node.
    reject_log_overrides(&config, node.kind())?;
    std::fs::create_dir_all(&config.rootdir)?;
    std::fs::create_dir_all(&config.log_dir)?;

    // Seed a cluster-shared searchable-encryption key into the keyring before
    // start so the node's getOrCreate (Go + Rust) finds the same key.
    super::seed_searchable_encryption_key(node.binary_path(), node.kind(), &config)
        .wrap_err_with(|| format!("{}: failed to seed searchable-encryption key", config.name))?;

    let api_url = format!("http://{}", config.http_addr);
    let named_patterns: Vec<NamedPattern> = patterns::node_patterns();

    let (program, args_owned, envs_owned) = node.command_parts(&config);
    let args: Vec<&str> = args_owned.iter().map(|s| s.as_str()).collect();
    let envs: Vec<(&str, &str)> = envs_owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();

    let mut process =
        crate::infra::ManagedProcess::spawn(&config.name, &program, &args, &envs, &config.log_dir)?;

    let stdout_path = config.log_dir.join("stdout.log");
    let log_tracker = LogTracker::start(stdout_path, patterns::DEFRA_READY_PATTERN, named_patterns);

    wait_ready_or_exit(&log_tracker, &mut process, &config, ready_timeout).await?;

    Ok(RunningNode {
        name: config.name.clone(),
        api_url,
        http_addr: config.http_addr.clone(),
        binary_path: node.binary_path().to_path_buf(),
        process,
        log_tracker,
        rootdir: config.rootdir.clone(),
        config,
        kind: node.kind(),
    })
}

/// Rust emits the readiness event from the HTTP server module. The longest
/// matching target prefix wins, with the last directive breaking a tie.
fn ready_target_level(overrides: &str) -> Option<&str> {
    overrides
        .split(';')
        .filter_map(|directive| directive.split_once(','))
        .filter(|(prefix, _)| !prefix.is_empty() && "defra_http::server".starts_with(prefix))
        .max_by_key(|(prefix, _)| prefix.len())
        .and_then(|(_, settings)| settings.rsplit(',').next()?.strip_prefix("level="))
}

/// Refuse log overrides that would hide the ready line the start waits for.
fn reject_log_overrides(config: &NodeConfig, kind: NodeKind) -> Result<()> {
    let flags = super::extra_arg_flags(&config.extra_args);
    let last = |name: &str| {
        flags
            .iter()
            .rev()
            .find(|(flag, _)| *flag == name)
            .and_then(|(_, value)| *value)
    };
    if let Some(output) = last("log-output").filter(|output| *output != "stdout") {
        crate::error::bail!(
            "node {}: --log-output {output} in extra_args hides the ready line the harness waits for",
            config.name
        );
    }
    let target = match kind {
        NodeKind::Rust => last("log-overrides").and_then(ready_target_level),
        NodeKind::Go => None,
    };
    if let Some(level) = target.or_else(|| last("log-level")) {
        if !level.eq_ignore_ascii_case("info") && !level.eq_ignore_ascii_case("debug") {
            let flag = if target.is_some() {
                "log-overrides"
            } else {
                "log-level"
            };
            crate::error::bail!(
                "node {}: --{flag} in extra_args hides the ready line the harness waits for (level {level})",
                config.name
            );
        }
    }
    Ok(())
}

/// Wait for the ready pattern, failing fast if the child exits first.
///
/// A stolen port kills the child within milliseconds of spawn; without exit
/// detection the caller would burn the full `ready_timeout` before learning
/// anything, and the logs explaining why would never surface in the error.
async fn wait_ready_or_exit(
    log_tracker: &LogTracker,
    process: &mut crate::infra::ManagedProcess,
    config: &NodeConfig,
    ready_timeout: Duration,
) -> Result<()> {
    let ready = log_tracker.wait_for_ready(ready_timeout);
    tokio::pin!(ready);
    loop {
        tokio::select! {
            r = &mut ready => {
                // The bind error can come before the ERROR line that ended
                // the wait, so the log tail decides, not that line alone.
                return match r.wrap_err_with(|| format!("{}: did not become ready", config.name)) {
                    // Classified on the logs the child wrote, before this
                    // caller's context -- which carries the node's own name --
                    // is added: a name that reads like a bind failure must not
                    // make an unrelated failure retryable.
                    Err(e) if tail_indicates_port_conflict(&log_tail(config)) => {
                        Err(Error::PortConflict(Box::new(e)))
                    }
                    other => other,
                };
            }
            _ = tokio::time::sleep(Duration::from_millis(50)) => {
                if process.is_running() {
                    continue;
                }
                // The tail loop polls the log file every 10ms, so the ready
                // line may be written but not yet delivered. The grace wait
                // only collects diagnostics: the child has exited, so no
                // handle for it may be returned even if the tail delivered
                // its ready line meanwhile.
                let _ = tokio::time::timeout(Duration::from_millis(300), &mut ready).await;
                let tail = log_tail(config);
                let err = crate::error::err!(
                    "{}: process exited before becoming ready\n{}",
                    config.name,
                    tail
                );
                if tail_indicates_port_conflict(&tail) {
                    return Err(Error::PortConflict(Box::new(err)));
                }
                return Err(err);
            }
        }
    }
}

/// Last lines of the node's stderr/stdout logs, for exit diagnostics.
fn log_tail(config: &NodeConfig) -> String {
    const TAIL_LINES: usize = 15;
    let mut out = String::new();
    for file in ["stderr.log", "stdout.log"] {
        // Decoded lossily: one invalid byte must not discard the bind
        // diagnostic the retry decision depends on.
        let Ok(bytes) = std::fs::read(config.log_dir.join(file)) else {
            continue;
        };
        let content = String::from_utf8_lossy(&bytes);
        let mut tail: Vec<&str> = content.lines().rev().take(TAIL_LINES).collect();
        tail.reverse();
        if !tail.is_empty() {
            out.push_str(&format!(
                "--- {} (last {} lines) ---\n{}\n",
                file,
                tail.len(),
                tail.join("\n")
            ));
        }
    }
    if out.is_empty() {
        out.push_str("(no log output captured)");
    }
    out
}

/// Rust bind errors read "Address already in use"; Go's read
/// "bind: address already in use"; tokio/libp2p variants surface
/// `AddrInUse`. All collapse under a lowercase substring check, on records
/// that are not INFO: a healthy node's INFO lines describe ports too.
fn tail_indicates_port_conflict(tail: &str) -> bool {
    tail.lines()
        .filter(|line| !is_info_record(line))
        .any(|line| {
            let lower = line.to_lowercase();
            lower.contains("address already in use") || lower.contains("addrinuse")
        })
}

/// Whether the line is an INFO record, in either log format.
fn is_info_record(line: &str) -> bool {
    line.split_whitespace().any(|field| {
        field == "INFO"
            || field
                .strip_prefix("level=")
                .is_some_and(|level| level.trim_matches('"').eq_ignore_ascii_case("info"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    struct StubNode {
        script: String,
        binary: PathBuf,
        kind: NodeKind,
    }

    impl StubNode {
        fn new(script: &str) -> Self {
            Self {
                script: script.to_string(),
                binary: PathBuf::from("/bin/sh"),
                kind: NodeKind::Rust,
            }
        }

        fn go(script: &str) -> Self {
            Self {
                kind: NodeKind::Go,
                ..Self::new(script)
            }
        }
    }

    impl DefraNode for StubNode {
        fn kind(&self) -> NodeKind {
            self.kind
        }

        fn command_parts(
            &self,
            _config: &NodeConfig,
        ) -> (PathBuf, Vec<String>, Vec<(String, String)>) {
            (
                self.binary.clone(),
                vec!["-c".to_string(), self.script.clone()],
                vec![],
            )
        }

        fn binary_path(&self) -> &Path {
            &self.binary
        }
    }

    fn test_config(label: &str) -> NodeConfig {
        let dir = std::env::temp_dir().join(format!(
            "defra-harness-running-test-{}-{}",
            label,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        NodeConfig::new(
            format!("stub-{}", label),
            dir.join("data"),
            dir.join("logs"),
            "127.0.0.1:0",
        )
    }

    #[tokio::test]
    async fn port_conflict_exit_fails_fast_and_is_classified() {
        let node = StubNode::new(
            "echo 'Error: failed to listen: Address already in use (os error 48)' >&2; exit 1",
        );
        let config = test_config("addrinuse");
        let started = std::time::Instant::now();
        let err = match start_node(&node, config, Duration::from_secs(30)).await {
            Ok(_) => panic!("bind-conflict exit must fail"),
            Err(e) => e,
        };
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "must fail fast on child exit, not wait out the ready timeout (took {:?})",
            started.elapsed()
        );
        assert!(
            err.is_port_conflict(),
            "error must be classified as a port conflict: {err:?}"
        );
        assert!(
            format!("{err:?}").contains("Address already in use"),
            "error must include the child's log tail: {err:?}"
        );
    }

    #[tokio::test]
    async fn a_url_override_is_refused_for_both_node_kinds() {
        for node in [
            StubNode::new("exec sleep 30"),
            StubNode::go("exec sleep 30"),
        ] {
            let mut config = test_config("url-override");
            config.extra_args = vec!["--url".to_string(), "127.0.0.1:1".to_string()];
            let error = match start_node(&node, config, Duration::from_secs(5)).await {
                Ok(_) => panic!("a URL override must not reach the child"),
                Err(error) => error,
            };
            assert!(error.to_string().contains("http_addr"), "{error:?}");
        }
    }

    #[tokio::test]
    async fn an_override_that_hides_the_ready_line_is_refused() {
        for extra in [
            vec!["--log-output=stderr"],
            vec!["--log-output", "stderr"],
            vec!["--log-level=error"],
            vec!["--log-level", "fatal"],
            vec!["--log-overrides=defra_http,level=error"],
            vec!["--log-overrides", "defra_http::server,level=FATAL"],
            vec!["--log-overrides=defra_http::server,level=error;defra_http,level=info"],
            vec!["--log-overrides=defra_http,level=info;defra_http,level=error"],
        ] {
            let node = StubNode::new("exec sleep 30");
            let mut config = test_config("log-override");
            config.extra_args = extra.iter().map(|arg| arg.to_string()).collect();
            let error = match start_node(&node, config, Duration::from_secs(5)).await {
                Ok(_) => panic!("{extra:?} must not reach the child"),
                Err(error) => error,
            };
            assert!(error.to_string().contains("ready line"), "{error:?}");
        }
        // A more specific or later directive can restore the HTTP event.
        for extra in [
            vec!["--log-output=stdout"],
            vec!["--log-level=info"],
            vec!["--log-overrides=db,level=error"],
            vec!["--log-overrides=defra_http,level=error;defra_http::server,level=info"],
            vec!["--log-overrides=defra_http,level=fatal;defra_http,level=debug"],
            vec!["--log-level=error", "--log-overrides=defra_http,level=info"],
        ] {
            let node = StubNode::new("echo 'Providing HTTP API at 127.0.0.1:0'; exec sleep 30");
            let mut config = test_config("log-override-allowed");
            config.extra_args = extra.iter().map(|arg| arg.to_string()).collect();
            start_node(&node, config, Duration::from_secs(10))
                .await
                .unwrap_or_else(|error| panic!("{extra:?} keeps the ready line: {error:?}"));
        }
    }

    #[test]
    fn rust_target_overrides_do_not_apply_to_go_readiness() {
        let mut config = test_config("go-logs");
        config.extra_args = vec!["--log-overrides=defra_http,level=error".into()];
        assert!(reject_log_overrides(&config, NodeKind::Go).is_ok());
        config.extra_args.push("--log-level=error".into());
        assert!(reject_log_overrides(&config, NodeKind::Go).is_err());
    }

    #[tokio::test]
    async fn a_node_name_that_reads_like_a_bind_failure_is_not_a_port_conflict() {
        let node = StubNode::new("echo 'panic: something unrelated' >&2; exit 2");
        let mut config = test_config("name");
        config.name = "addrinuse-worker".to_string();
        let error = match start_node(&node, config, Duration::from_secs(5)).await {
            Ok(_) => panic!("a non-zero exit must fail"),
            Err(error) => error,
        };
        assert!(
            !error.is_port_conflict(),
            "the node's own name must not classify the failure: {error:?}"
        );
    }

    #[tokio::test]
    async fn an_info_line_naming_a_conflict_is_not_a_port_conflict() {
        let node = StubNode::new(
            "echo 'INFO pinc public addr 127.0.0.1:1 error=AddrInUse'; \
             echo 'panic: something unrelated' >&2; exit 2",
        );
        let config = test_config("info-conflict");
        let error = match start_node(&node, config, Duration::from_secs(5)).await {
            Ok(_) => panic!("a non-zero exit must fail"),
            Err(error) => error,
        };
        assert!(
            !error.is_port_conflict(),
            "an INFO record must not classify the failure: {error:?}"
        );
    }

    #[tokio::test]
    async fn unrelated_exit_fails_fast_without_port_conflict_marker() {
        let node = StubNode::new("echo 'panic: something unrelated' >&2; exit 2");
        let config = test_config("unrelated");
        let started = std::time::Instant::now();
        let err = match start_node(&node, config, Duration::from_secs(30)).await {
            Ok(_) => panic!("non-zero exit must fail"),
            Err(e) => e,
        };
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(
            !err.is_port_conflict(),
            "unrelated failures must not be classified as port conflicts: {err:?}"
        );
    }

    #[tokio::test]
    async fn an_error_line_fails_startup_before_the_node_exits() {
        let node = StubNode::new("echo 'ERROR failed to start'; exec sleep 30");
        let config = test_config("startup-error");
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            start_node(&node, config, Duration::from_secs(30)),
        )
        .await
        .expect("startup must fail before its readiness timeout");
        let error = match result {
            Ok(_) => panic!("a node that logged an error must fail startup"),
            Err(error) => error,
        };
        let message = error.to_string();
        assert!(message.contains("node error:"), "{error:?}");
        assert!(message.contains("ERROR failed to start"), "{error:?}");
    }

    #[tokio::test]
    async fn a_logged_bind_error_while_waiting_is_a_port_conflict() {
        let node = StubNode::new(
            "echo 'ERROR Failed to bind HTTP server error=Address already in use (os error 48)'; \
             echo 'ERROR HTTP server exited unexpectedly'; exec sleep 30",
        );
        let config = test_config("logged-bind");
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            start_node(&node, config, Duration::from_secs(30)),
        )
        .await
        .expect("startup must fail before its readiness timeout");
        let error = match result {
            Ok(_) => panic!("a node that logged a bind error must fail startup"),
            Err(error) => error,
        };
        assert!(error.is_port_conflict(), "{error:?}");
    }

    #[tokio::test]
    async fn ready_line_before_exit_still_counts_as_started() {
        let node = StubNode::new("echo 'Providing HTTP API at 127.0.0.1:0'; sleep 30");
        let config = test_config("ready");
        let running = start_node(&node, config, Duration::from_secs(10))
            .await
            .expect("ready node must start");
        drop(running);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restart_waits_for_new_readiness_not_a_stale_log() {
        let node = StubNode::new(
            "echo 'new process starting'; sleep 0.2; echo 'Providing HTTP API at fresh'; sleep 30",
        );
        let config = test_config("stale-ready");
        std::fs::create_dir_all(&config.log_dir).unwrap();
        std::fs::write(
            config.log_dir.join("stdout.log"),
            format!(
                "Providing HTTP API at stale\n{}",
                "stale output\n".repeat(20_000)
            ),
        )
        .unwrap();

        let running = start_node(&node, config.clone(), Duration::from_secs(5))
            .await
            .expect("new process must become ready");
        let log = std::fs::read_to_string(config.log_dir.join("stdout.log")).unwrap();
        assert!(log.contains("Providing HTTP API at fresh"));
        drop(running);
    }
}
