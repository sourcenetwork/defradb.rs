use std::process::Command;

use clap::Parser;
use cli::cli::Cli;
use cli::config::Config;

// Tracing installs a process-wide subscriber. Run each configuration in a
// fresh process so the test neither changes nor inherits another test's filter.
#[test]
#[mantra_macros::req_test("defra.cli.config.log_overrides")]
fn target_overrides_filter_emitted_events() {
    const PROBE: &str = "DEFRA_TEST_LOG_ARGUMENT";
    if let Ok(argument) = std::env::var(PROBE) {
        let mut args = vec!["defradb", "--no-log-color", "version"];
        if !argument.is_empty() {
            args.extend(["--log-overrides", &argument]);
        }
        let config = Config::load(&Cli::parse_from(args)).unwrap();
        let handle = cli::logging::init(&config, &edge::testing::edge(), false, false).unwrap();
        tracing::debug!(target: "db", "db-debug");
        tracing::debug!(target: "db::read", "child-debug");
        tracing::debug!(target: "other", "other-debug");
        tracing::info!(target: "db", "db-info");
        tracing::info!(target: "other", "other-info");
        handle.finish();
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let run = |argument: &str, environment: &str, base: Option<&str>| {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .env_clear()
            .env("DEFRA_ROOTDIR", root.path())
            .env(PROBE, argument)
            .env("DEFRA_LOG_OVERRIDES", environment)
            .args(["target_overrides_filter_emitted_events", "--nocapture"]);
        if let Some(spec) = base {
            command.env("RUST_LOG", spec);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    for basic in [run("", "", None), run(";;", "", Some("info"))] {
        assert!(
            basic.contains("db-info") && basic.contains("other-info"),
            "{basic}"
        );
        assert!(!basic.contains("-debug"), "{basic}");
    }
    for log in [
        run("db,level=debug;", "", None),
        run("", ";db,level=error;;db,level=debug;", None),
        run(
            "db,level=error;db,level=debug",
            "db,level=info",
            Some("info,db=error"),
        ),
    ] {
        assert!(
            log.contains("db-debug") && log.contains("child-debug"),
            "{log}"
        );
        assert!(!log.contains("other-debug"), "{log}");
        assert!(
            log.contains("db-info") && log.contains("other-info"),
            "{log}"
        );
    }
    let specific = run(
        "db,level=debug;other,level=fatal",
        "",
        Some("debug,db::read=off"),
    );
    assert!(specific.contains("db-debug"), "{specific}");
    assert!(
        !specific.contains("child-debug") && !specific.contains("other-"),
        "{specific}"
    );
}

#[test]
#[mantra_macros::req_test("defra.cli.config.log_overrides")]
fn invalid_directives_stop_the_command() {
    let root = tempfile::tempdir().unwrap();
    for bad in [
        "db",
        " ",
        ",level=debug",
        "db,format=json",
        "db,level=bad",
        "db,level=info,color=true",
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_defradb"))
            .env_clear()
            .env("DEFRA_ROOTDIR", root.path())
            .arg("version")
            .arg(format!("--log-overrides=other,level=info;;{bad};"))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let err = String::from_utf8(output.stderr).unwrap();
        assert!(
            err.contains(&format!("invalid log override `{bad}`")),
            "{err}"
        );
        assert!(output.stdout.is_empty(), "{err}");
    }
}
