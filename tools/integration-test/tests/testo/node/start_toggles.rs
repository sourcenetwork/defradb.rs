use clap::Parser;
use cli::cli::{Cli, Command};

#[test]
#[mantra_macros::req_test("defra.cli.start.shell_booleans")]
fn start_toggles_accept_shell_booleans() {
    // Run the actual parser in a child: never change another test's environment.
    const CASE: &str = "DEFRA_TEST_START_TOGGLES";
    const ENV: &str = "DEFRA_P2P_REBROADCAST_ON_MERGE";
    if std::env::var_os(CASE).is_none() {
        for value in [None, Some("0")] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "node::start_toggles::start_toggles_accept_shell_booleans",
                ])
                .env(CASE, "1")
                .env_remove(ENV);
            if let Some(value) = value {
                child.env(ENV, value);
            }
            let output = child.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{stderr}"
            );
        }
        return;
    }
    let parse = |flags: &[&str]| {
        let Command::Start(args) = Cli::try_parse_from(
            ["defradb", "start"]
                .into_iter()
                .chain(flags.iter().copied()),
        )
        .unwrap()
        .command
        else {
            panic!("expected start")
        };
        (args.at_rest_encryption, args.p2p_rebroadcast_on_merge)
    };
    assert_eq!(parse(&[]), (None, std::env::var_os(ENV).map(|_| false)));
    for (suffix, expected) in [
        ("", true),
        ("=1", true),
        ("=0", false),
        ("=yes", true),
        ("=No", false),
        ("=ON", true),
        ("=off", false),
        ("=true", true),
        ("=false", false),
    ] {
        assert_eq!(
            parse(&[
                &format!("--at-rest-encryption{suffix}"),
                &format!("--p2p-rebroadcast-on-merge{suffix}")
            ]),
            (Some(expected), Some(expected)),
            "{suffix}"
        );
    }
    for flag in ["--at-rest-encryption", "--p2p-rebroadcast-on-merge"] {
        assert!(Cli::try_parse_from(["defradb", "start", &format!("{flag}=maybe")]).is_err());
        assert!(Cli::try_parse_from(["defradb", "start", flag, "off"]).is_err());
    }
}
