//! `datastore.vector_merge_workers`, `--vector-merge-workers` and
//! `DEFRA_VECTOR_MERGE_WORKERS`: the threads one DiskANN background merge runs
//! on.

use clap::{CommandFactory, Parser};
use cli::cli::{Cli, Command};
use cli::config::Config;
use db::index::vector::merge_workers::VectorMergeWorkers;

fn count(workers: usize) -> VectorMergeWorkers {
    VectorMergeWorkers::Count(workers.try_into().unwrap())
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn an_unset_count_is_auto() {
    let mut value = serde_json::to_value(Config::default()).unwrap();
    value["datastore"]
        .as_object_mut()
        .unwrap()
        .remove("vector_merge_workers");
    let config: Config = serde_json::from_value(value).unwrap();
    assert_eq!(
        config.datastore.vector_merge_workers,
        VectorMergeWorkers::Auto
    );
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn the_flag_overrides_the_config_key() {
    let mut config: Config =
        serde_saphyr::from_str("datastore:\n  vector_merge_workers: 3\n").unwrap();
    assert_eq!(config.datastore.vector_merge_workers, count(3));
    let config_auto: Config =
        serde_saphyr::from_str("datastore:\n  vector_merge_workers: auto\n").unwrap();
    assert_eq!(
        config_auto.datastore.vector_merge_workers,
        VectorMergeWorkers::Auto
    );

    let cli = Cli::try_parse_from(["defra", "start", "--vector-merge-workers=1"]).unwrap();
    let Command::Start(args) = cli.command else {
        panic!("expected start command")
    };
    args.apply_to_config(&mut config).unwrap();
    assert_eq!(config.datastore.vector_merge_workers, count(1));

    let command = Cli::command();
    let start = command.find_subcommand("start").unwrap();
    let flag = start
        .get_arguments()
        .find(|arg| arg.get_long() == Some("vector-merge-workers"))
        .unwrap();
    assert_eq!(
        flag.get_env().and_then(|env| env.to_str()),
        Some("DEFRA_VECTOR_MERGE_WORKERS")
    );
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn zero_and_nonsense_are_refused() {
    for bad in ["0", "-1", "four", ""] {
        let refused =
            Cli::try_parse_from(["defra", "start", &format!("--vector-merge-workers={bad}")])
                .err()
                .unwrap_or_else(|| panic!("{bad:?} was taken"))
                .to_string();
        assert!(
            refused.contains("is not one of: auto, or a count of at least 1"),
            "{bad:?}: {refused}"
        );
        let refused = serde_saphyr::from_str::<Config>(&format!(
            "datastore:\n  vector_merge_workers: \"{bad}\"\n"
        ))
        .err()
        .unwrap_or_else(|| panic!("{bad:?} was read"))
        .to_string();
        assert!(
            refused.contains("is not one of: auto, or a count of at least 1"),
            "{bad:?}: {refused}"
        );
    }
    assert!(serde_saphyr::from_str::<Config>("datastore:\n  vector_merge_workers: 0\n").is_err());
}
