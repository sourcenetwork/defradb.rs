//! `datastore.compact_idle_secs`, `datastore.compact_on_close_secs` and their
//! flags: when a node compacts its store.

use clap::Parser;
use cli::cli::{Cli, Command};
use cli::config::Config;

#[test]
#[mantra_macros::req_test("defra.storage.compaction.config")]
fn unset_periods_are_the_defaults() {
    let mut value = serde_json::to_value(Config::default()).unwrap();
    let datastore = value["datastore"].as_object_mut().unwrap();
    datastore.remove("compact_idle_secs");
    datastore.remove("compact_on_close_secs");
    let config: Config = serde_json::from_value(value).unwrap();
    assert_eq!(config.datastore.compact_idle_secs, 60);
    assert_eq!(config.datastore.compact_on_close_secs, 10);
}

#[test]
#[mantra_macros::req_test("defra.storage.compaction.config")]
fn the_flags_override_the_config_keys() {
    let mut config: Config = serde_saphyr::from_str(
        "datastore:\n  compact_idle_secs: 300\n  compact_on_close_secs: 0\n",
    )
    .unwrap();
    assert_eq!(config.datastore.compact_idle_secs, 300);
    assert_eq!(config.datastore.compact_on_close_secs, 0);

    let cli = Cli::try_parse_from([
        "defra",
        "start",
        "--compact-idle-secs=0",
        "--compact-on-close-secs=20",
    ])
    .unwrap();
    let Command::Start(args) = cli.command else {
        panic!("expected start command")
    };
    args.apply_to_config(&mut config).unwrap();
    assert_eq!(config.datastore.compact_idle_secs, 0);
    assert_eq!(config.datastore.compact_on_close_secs, 20);
}
