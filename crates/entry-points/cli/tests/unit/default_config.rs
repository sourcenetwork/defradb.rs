use std::fs;
use std::io::{self, Write};

use super::{install_defaults, yaml_value, Config};
use crate::error::Error;

const SETTINGS: &str = "replicator:\n  retryintervals: [11, 22]\n";

#[test]
#[mantra_macros::req_test("defra.cli.config.install_defaults")]
fn a_config_installed_during_staging_wins() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.yaml");
    install_defaults(root.path(), &path, &mut |file| {
        file.write_all(b"development: false\n")?;
        assert!(!path.exists());
        fs::write(&path, SETTINGS)
    })
    .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), SETTINGS);
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
#[mantra_macros::req_test("defra.cli.config.install_defaults")]
fn failed_staging_leaves_no_partial_config() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.yaml");
    let error = install_defaults(root.path(), &path, &mut |file| {
        file.write_all(b"replicator:")?;
        assert!(!path.exists());
        Err(io::Error::other("interrupted write"))
    })
    .unwrap_err();
    let Error::WriteConfig {
        path: failed,
        source,
    } = error
    else {
        panic!("wrong config error: {error}")
    };
    assert_eq!(failed, path);
    assert_eq!(source.to_string(), "interrupted write");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
#[mantra_macros::req_test("defra.cli.config.install_defaults")]
fn a_new_config_is_complete_and_existing_settings_are_kept() {
    let root = tempfile::tempdir().unwrap();
    let config = Config {
        rootdir: root.path().join("new"),
        ..Config::default()
    };
    let path = config.rootdir.join("config.yaml");
    config.create_if_missing().unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        yaml_value::serialize_yaml(&Config::default()).unwrap()
    );
    fs::write(&path, SETTINGS).unwrap();
    config.create_if_missing().unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), SETTINGS);
    assert_eq!(fs::read_dir(config.rootdir).unwrap().count(), 1);
}
