//! Store sizing flags and config keys are the public tuning surface.

use clap::Parser;
use cli::cli::{Cli, Command};
use cli::config::{Config, StoreProfile};

fn load(args: &[&str]) -> Result<Config, String> {
    let cli = Cli::try_parse_from(args).map_err(|error| error.to_string())?;
    let mut config = Config::load(&cli).map_err(|error| error.to_string())?;
    if let Command::Start(start) = &cli.command {
        start
            .apply_to_config(&mut config)
            .map_err(|error| error.to_string())?;
    }
    Ok(config)
}

#[test]
#[mantra_macros::req_test("defra.storage.tuning.flags")]
fn store_tuning_flags_reach_the_config() {
    let root = tempfile::tempdir().expect("root directory");
    let rootdir = root.path().to_string_lossy().into_owned();
    let config = load(&[
        "defradb",
        "--rootdir",
        &rootdir,
        "start",
        "--store-profile",
        "embedded",
        "--store-memory-budget",
        "67108864",
        "--store-block-cache-size",
        "8388608",
        "--store-write-buffer-size",
        "2097152",
    ])
    .expect("valid store tuning flags");

    assert_eq!(config.datastore.store_profile, StoreProfile::Embedded);
    assert_eq!(config.datastore.memory_budget, Some(64 * 1024 * 1024));
    assert_eq!(config.datastore.block_cache_size, Some(8 * 1024 * 1024));
    assert_eq!(config.datastore.write_buffer_size, Some(2 * 1024 * 1024));
}

#[test]
#[mantra_macros::req_test("defra.storage.tuning.flags")]
fn store_tuning_flags_are_in_start_help() {
    let help = Cli::try_parse_from(["defradb", "start", "--help"])
        .expect_err("help exits before parsing a command")
        .to_string();

    for flag in [
        "--store-profile",
        "--store-memory-budget",
        "--store-block-cache-size",
        "--store-write-buffer-size",
    ] {
        assert!(
            help.contains(flag),
            "start help does not name {flag}: {help}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.storage.tuning.flags")]
fn store_tuning_config_keys_are_read_from_yaml() {
    let root = tempfile::tempdir().expect("root directory");
    std::fs::write(
        root.path().join("config.yaml"),
        "datastore:\n  store_profile: embedded\n  memory_budget: 67108864\n  block_cache_size: 8388608\n  write_buffer_size: 2097152\n",
    )
    .expect("write config");
    let rootdir = root.path().to_string_lossy().into_owned();
    let config = load(&["defradb", "--rootdir", &rootdir, "version"]).expect("valid config");

    assert_eq!(config.datastore.store_profile, StoreProfile::Embedded);
    assert_eq!(config.datastore.memory_budget, Some(64 * 1024 * 1024));
    assert_eq!(config.datastore.block_cache_size, Some(8 * 1024 * 1024));
    assert_eq!(config.datastore.write_buffer_size, Some(2 * 1024 * 1024));
}

#[test]
#[mantra_macros::req_test("defra.storage.tuning.validation")]
fn an_invalid_store_memory_budget_names_the_minimum() {
    let root = tempfile::tempdir().expect("root directory");
    let rootdir = root.path().to_string_lossy().into_owned();
    let error = load(&[
        "defradb",
        "--rootdir",
        &rootdir,
        "start",
        "--store-memory-budget",
        "16777215",
    ])
    .expect_err("a budget below 16 MiB is refused");

    assert_eq!(
        error,
        "invalid config: store memory budget 16777215 bytes is below the minimum of 16777216 bytes"
    );
}

#[test]
#[mantra_macros::req_test("defra.storage.tuning.validation")]
fn a_zero_write_buffer_is_refused() {
    let root = tempfile::tempdir().expect("root directory");
    let rootdir = root.path().to_string_lossy().into_owned();
    let error = load(&[
        "defradb",
        "--rootdir",
        &rootdir,
        "start",
        "--store-write-buffer-size",
        "0",
    ])
    .expect_err("a zero write buffer is refused");

    assert_eq!(
        error,
        "invalid config: store write buffer size must be greater than 0 bytes"
    );
}

#[test]
#[mantra_macros::req_test("defra.storage.tuning.validation")]
fn overrides_must_fit_the_memory_budget() {
    let root = tempfile::tempdir().expect("root directory");
    let rootdir = root.path().to_string_lossy().into_owned();
    let error = load(&[
        "defradb",
        "--rootdir",
        &rootdir,
        "start",
        "--store-memory-budget",
        "16777216",
        "--store-block-cache-size",
        "12582912",
        "--store-write-buffer-size",
        "1048576",
    ])
    .expect_err("the overrides exceed the budget");

    assert_eq!(
        error,
        "invalid config: store memory budget 16777216 bytes cannot hold a 12582912-byte block \
         cache and six 1048576-byte write buffers"
    );
}
