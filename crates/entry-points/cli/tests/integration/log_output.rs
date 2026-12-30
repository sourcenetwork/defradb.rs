use std::io::{pipe, PipeWriter};
use std::process::Command;

fn broken_stream() -> PipeWriter {
    let (reader, writer) = pipe().unwrap();
    drop(reader);
    writer
}

#[test]
#[mantra_macros::req_test("defra.cli.log_delivery")]
fn writer_failure_never_changes_command_status_or_payload() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config.yaml");
    std::fs::write(&config, "api:\n  audience: someone\nlog:\n  caller: true\n").unwrap();
    for format in ["text", "json"] {
        let run = || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_defradb"));
            command
                .arg("--rootdir")
                .arg(root.path())
                .args(["--log-format", format, "--no-keyring", "--no-telemetry"])
                .env("RUST_LOG", "warn");
            command
        };
        let success = run()
            .args(["--log-output", "stderr", "version", "--format", "json"])
            .stderr(broken_stream())
            .output()
            .unwrap();
        assert!(success.status.success(), "{format}: {success:?}");
        assert!(
            serde_json::from_slice::<serde_json::Value>(&success.stdout).unwrap()["version"]
                .is_string()
        );
        let failed = run()
            .args(["--log-output", "stdout", "client", "query"])
            .stdout(broken_stream())
            .output()
            .unwrap();
        let diagnostic = String::from_utf8(failed.stderr).unwrap();
        assert_eq!(failed.status.code(), Some(1), "{diagnostic}");
        assert!(
            diagnostic.contains("either a query or --file must be provided"),
            "{diagnostic}"
        );
        assert_eq!(
            diagnostic
                .matches("warning: failed to write logs to stdout")
                .count(),
            1,
            "{diagnostic}"
        );
        let healthy = run()
            .args(["--log-output", "stderr", "version", "--format", "json"])
            .output()
            .unwrap();
        assert!(healthy.status.success());
        assert_eq!(success.stdout, healthy.stdout);
        let warnings = String::from_utf8(healthy.stderr).unwrap();
        assert!(
            warnings.contains("api.audience is ignored")
                && warnings.contains("log.caller is ignored"),
            "{warnings}"
        );
        assert!(!warnings.contains("failed to write logs"));
    }
}
