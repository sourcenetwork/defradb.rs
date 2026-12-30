use clap::Parser;
use cli::cli::{Cli, Command};
use cli::config::Config;
use storage::stores::RetryInfo;

#[test]
fn omitted_retry_intervals_keep_the_default_ladder() {
    let mut value = serde_json::to_value(Config::default()).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .remove("replicator_retry_intervals");
    let config: Config = serde_json::from_value(value).unwrap();
    config.validate().unwrap();
    assert_eq!(
        config.replicator_retry_intervals,
        Config::default().replicator_retry_intervals
    );
}

#[test]
fn config_rejects_empty_or_zero_retry_intervals() {
    for intervals in [vec![], vec![0], vec![1, 0, 3]] {
        let config = Config {
            replicator_retry_intervals: intervals,
            ..Config::default()
        };
        assert!(config
            .validate()
            .unwrap_err()
            .to_string()
            .contains("replicator retry intervals"));
    }
}

#[test]
fn retry_flag_overrides_config_and_changes_the_runtime_schedule() {
    let cli =
        Cli::try_parse_from(["defra", "start", "--replicator-retry-intervals=1,600"]).unwrap();
    let Command::Start(args) = cli.command else {
        panic!("expected start command")
    };
    let mut config = Config::default();
    args.apply_to_config(&mut config).unwrap();
    assert_eq!(config.replicator_retry_intervals, [1, 600]);
    let mut info = RetryInfo::new_initial();
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    info.bump_with_schedule("peer", &config.retry_schedule().unwrap());
    let after = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(info.next_retry_unix > before && info.next_retry_unix <= after + 1);
}

#[test]
#[mantra_macros::req_test("defra.net.replicator.start_schedule")]
fn start_validates_the_effective_retry_schedule() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.yaml");
    let secret_file = root.path().join(".env");
    let global = [
        "defra",
        "--rootdir",
        root.path().to_str().unwrap(),
        "--secret-file",
        secret_file.to_str().unwrap(),
    ];
    let start = |flag: Option<&str>| {
        let cli = Cli::try_parse_from(global.into_iter().chain(["start"]).chain(flag)).unwrap();
        let mut config = Config::load(&cli).unwrap();
        let Command::Start(args) = cli.command else {
            panic!("expected start command")
        };
        args.apply_to_config(&mut config).map(|()| config)
    };
    let assert_invalid = |error| {
        assert!(
            matches!(
                error,
                cli::error::Error::InvalidRetrySchedule(storage::Error::InvalidRetryIntervals)
            ),
            "{error:?}"
        );
    };

    std::fs::write(&path, "replicator_retry_intervals: []\n").unwrap();
    let config = start(Some("--replicator-retry-intervals=1,600")).unwrap();
    assert_eq!(config.replicator_retry_intervals, [1, 600]);
    config.retry_schedule().unwrap();

    assert_invalid(start(None).unwrap_err());
    let version = Cli::try_parse_from(global.into_iter().chain(["version"])).unwrap();
    assert_invalid(Config::load(&version).unwrap_err());

    std::fs::write(&path, "replicator:\n  retryintervals: [30, 60]\n").unwrap();
    assert_invalid(start(Some("--replicator-retry-intervals=1,0")).unwrap_err());
}

#[test]
fn malformed_retry_flags_are_rejected() {
    for value in ["-1", "1,nope", "4294967296"] {
        assert!(Cli::try_parse_from([
            "defra",
            "start",
            &format!("--replicator-retry-intervals={value}")
        ])
        .is_err());
    }
}
