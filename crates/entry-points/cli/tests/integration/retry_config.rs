use clap::Parser;
use cli::cli::{Cli, Command};
use cli::config::Config;
use storage::stores::RetryInfo;

fn retry_config_from_file(body: &str) -> cli::error::Result<Config> {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("config.yaml"), body).unwrap();
    let cli = Cli::try_parse_from([
        "defradb",
        "--rootdir",
        root.path().to_str().unwrap(),
        "version",
    ])
    .unwrap();
    Config::load(&cli)
}

#[test]
#[mantra_macros::req_test("defra.cli.config.yaml_merge")]
fn inherited_retry_intervals_are_loaded_before_migration() {
    for yaml in [
        "replicator: {retryintervals: [1, 2]}",
        "replicator: {<<: {retryintervals: [1, 2]}}",
        "defaults: &base {retryintervals: [1, 2]}\nreplicator: {<<: *base}",
    ] {
        assert_eq!(
            retry_config_from_file(yaml)
                .unwrap()
                .replicator_retry_intervals,
            [1, 2],
            "{yaml}"
        );
    }
    for yaml in [
        "replicator: {<<: {retryintervals: [1, 2]}, retryintervals: [3]}",
        "replicator: {retryintervals: [3], <<: {retryintervals: [1, 2]}}",
    ] {
        assert_eq!(
            retry_config_from_file(yaml)
                .unwrap()
                .replicator_retry_intervals,
            [3],
            "{yaml}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.config.yaml_merge")]
fn invalid_merge_reports_the_config_file() {
    let error = retry_config_from_file("replicator: {<<: 27}").unwrap_err();
    let cli::error::Error::ParseConfig { path, source } = error else {
        panic!("expected a config parse error, got {error}");
    };
    assert!(path.ends_with("config.yaml"));
    assert!(
        source.to_string().to_lowercase().contains("merge"),
        "{source}"
    );
}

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
fn zero_retry_flag_is_rejected_before_startup() {
    let cli = Cli::try_parse_from(["defra", "start", "--replicator-retry-intervals=1,0"]).unwrap();
    let Command::Start(args) = cli.command else {
        panic!("expected start command")
    };
    assert!(args.apply_to_config(&mut Config::default()).is_err());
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
