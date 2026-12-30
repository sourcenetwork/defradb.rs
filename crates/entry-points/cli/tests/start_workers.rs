use std::env;

use clap::Parser;
use cli::cli::{Cli, Command};
use cli::config::Config;
use workers::{Placement, Workers};

#[test]
#[mantra_macros::req_test("defra.cli.start.worker_count")]
fn worker_count_precedence_preserves_placement() {
    const CASE: &str = "DEFRA_TEST_WORKER_COUNT_SOURCE";
    if let Ok(source) = env::var(CASE) {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("config.yaml"),
            "workers: {count: \"3\", placement: unpinned}\n",
        )
        .unwrap();
        let rootdir = root.path().to_str().unwrap();
        let check = |flags: &[&str], expected| {
            let args = ["defradb", "--rootdir", rootdir, "start"];
            let cli = Cli::try_parse_from(args.into_iter().chain(flags.iter().copied())).unwrap();
            let mut config = Config::load(&cli).unwrap();
            let Command::Start(start) = cli.command else {
                panic!("expected start");
            };
            start.apply_to_config(&mut config).unwrap();
            assert_eq!(config.workers.placement.as_deref(), Some("unpinned"));
            let pool = config.workers.pool_config().unwrap();
            assert_eq!(pool.workers, Workers::Count(expected));
            assert_eq!(pool.placement, Placement::Unpinned);
        };
        match source.as_str() {
            "file" => check(&[], 3),
            "environment" => {
                check(&[], 4);
                check(&["--workers=2"], 2);
            }
            _ => panic!("unknown source: {source}"),
        }
        return;
    }

    for source in ["file", "environment"] {
        let mut child = std::process::Command::new(env::current_exe().unwrap());
        child.args(["--exact", "worker_count_precedence_preserves_placement"]);
        for (key, _) in env::vars_os() {
            if key.as_encoded_bytes().starts_with(b"DEFRA_") {
                child.env_remove(key);
            }
        }
        child.env(CASE, source);
        if source == "environment" {
            child.env("DEFRA_WORKERS", "4");
        }
        let output = child.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{source}: {stdout}\n{stderr}"
        );
    }
}
