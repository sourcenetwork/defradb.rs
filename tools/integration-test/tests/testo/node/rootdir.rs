use std::fs;
use std::path::Path;
use std::process::Command;

use clap::Parser;
use cli::cli::Cli;
use cli::config::Config;

#[test]
#[mantra_macros::req_test("defra.cli.config.rootdir")]
fn relative_and_absolute_roots_share_paths() {
    // Use a relative name without changing the working directory of other tests.
    let cwd = std::env::current_dir().unwrap();
    let dir = tempfile::tempdir_in(&cwd).unwrap();
    let relative = dir.path().strip_prefix(&cwd).unwrap().join("workspace");
    let absolute = cwd.join(&relative);
    let absent = dir.path().join("absent.env");
    let load = |root: &Path| {
        let args = Cli::parse_from([
            "defradb",
            "--rootdir",
            root.to_str().unwrap(),
            "--secret-file",
            absent.to_str().unwrap(),
            "version",
        ]);
        Config::load(&args).unwrap()
    };

    let defaults = load(&relative);
    assert_eq!(
        (defaults.data_path(), defaults.keyring_path()),
        (absolute.join("data"), absolute.join("keys"))
    );
    assert!(!absolute.exists());
    defaults.create_if_missing().unwrap();
    let saved = fs::read_to_string(absolute.join("config.yaml")).unwrap();
    for section in ["datastore", "keyring"] {
        assert!(cli::config::config_names(&saved, section, "path"));
    }
    let moved = dir.path().join("moved");
    fs::rename(&absolute, &moved).unwrap();
    let reloaded = load(&moved);
    assert_eq!(reloaded.data_path(), moved.join("data"));
    assert_eq!(reloaded.keyring_path(), moved.join("keys"));

    fs::create_dir(&absolute).unwrap();
    let file = absolute.join("config.yaml");
    assert_eq!(load(&absolute).data_path(), absolute.join("data"));
    assert!(!file.exists());
    for (setting, expected) in [
        (Path::new("custom"), absolute.join("custom")),
        (dir.path(), dir.path().to_owned()),
    ] {
        let yaml = format!(
            "datastore:\n  path: {}\nkeyring:\n  backend: file\n  path: {}\n",
            serde_json::to_string(&setting.join("data")).unwrap(),
            serde_json::to_string(&setting.join("keys")).unwrap()
        );
        fs::write(&file, &yaml).unwrap();
        for root in [&relative, &absolute] {
            let config = load(root);
            assert_eq!(config.data_path(), expected.join("data"));
            assert_eq!(config.keyring_path(), expected.join("keys"));
            config.create_if_missing().unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), yaml);
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), yaml);
        assert!(!expected.join("data").exists());
        assert!(!expected.join("keys").exists());
    }
}

fn command(cwd: &Path, env: &str) -> Command {
    let mut command = Command::new(integration_test::rust_binary());
    command
        .current_dir(cwd)
        .env_clear()
        .env("DEFRA_ROOTDIR", env);
    command
}

fn commands(cwd: &Path) -> [Command; 3] {
    let mut relative = command(cwd, "other");
    relative.args(["--rootdir", "workspace"]);
    let mut absolute = command(cwd, "other");
    absolute.arg("--rootdir").arg(cwd.join("workspace"));
    [command(cwd, "workspace"), relative, absolute]
}

#[cfg(unix)]
fn assert_config_read_failure(mut command: Command, root: &Path) {
    let config = root.join("config.yaml");
    let cause = fs::read_to_string(&config).unwrap_err();
    assert_ne!(cause.kind(), std::io::ErrorKind::NotFound);
    let expected = format!("failed to read config file {}: {cause}", config.display());
    let result = command
        .args(["--secret-file", "absent.env", "version"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(result.stderr).unwrap(),
        format!("Error: {expected}\n")
    );

    // Creation also checks the path directly if it changes after a successful load.
    let defaults = Config {
        rootdir: root.to_owned(),
        ..Config::default()
    };
    assert_eq!(
        defaults.create_if_missing().unwrap_err().to_string(),
        expected
    );
}

#[cfg(unix)]
#[test]
#[mantra_macros::req_test("defra.cli.config.lookup")]
fn version_reports_config_read_error_when_root_is_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    let contents = integration_test::scenario_id!();
    fs::write(&root, contents).unwrap();
    let mut version = command(dir.path(), "other");
    version.arg("--rootdir").arg(&root);
    assert_config_read_failure(version, &root);
    assert_eq!(fs::read_to_string(root).unwrap(), contents);
}

#[cfg(unix)]
#[test]
#[mantra_macros::req_test("defra.cli.config.lookup")]
fn a_config_link_loop_is_not_a_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join(integration_test::scenario_id!());
    fs::create_dir(&root).unwrap();
    let config = root.join("config.yaml");
    std::os::unix::fs::symlink("config.yaml", &config).unwrap();
    assert_config_read_failure(command(dir.path(), root.to_str().unwrap()), &root);
    assert_eq!(fs::read_link(config).unwrap(), Path::new("config.yaml"));
}

#[test]
#[mantra_macros::req_test("defra.cli.config.rootdir")]
fn checkpoint_uses_the_selected_root_once() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().canonicalize().unwrap();
    let root = cwd.join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("config.yaml"), "datastore:\n  path: selected\n").unwrap();
    let expected = format!(
        "Error: invalid datastore type: storage checkpoint source has no manifest: {}",
        root.join("selected").display()
    );
    for mut command in commands(&cwd) {
        let result = command
            .args(["storage", "checkpoint", "copy"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(stderr.lines().any(|line| line == expected), "{stderr}");
        assert!(!cwd.join("copy").exists());
        assert!(!root.join("selected").exists());
        assert!(!root.join("workspace").exists());
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.config.rootdir")]
fn empty_file_keyring_opens_under_the_selected_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("config.yaml"),
        "keyring:\n  backend: file\n  path: selected\n",
    )
    .unwrap();
    for cmd in commands(dir.path()) {
        assert_empty_keyring(cmd, &root.join("selected"));
        assert!(!root.join("workspace").exists());
        fs::remove_dir_all(root.join("selected")).unwrap();
    }

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;

        let cwd = dir.path().join(std::ffi::OsStr::from_bytes(b"cwd-\xff"));
        fs::create_dir(&cwd).unwrap();
        assert_empty_keyring(command(&cwd, "workspace"), &cwd.join("workspace/keys"));
    }
}

fn assert_empty_keyring(mut command: Command, expected: &Path) {
    let result = command
        .env("DEFRA_KEYRING_SECRET", "synthetic-empty-fixture")
        .args(["keyring", "list"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(0));
    assert_eq!(result.stdout, b"No keys found in the keyring.\n");
    assert!(expected.is_dir(), "expected {expected:?}");
}
