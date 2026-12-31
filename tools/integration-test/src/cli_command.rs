//! Spawning the defra CLI with its own root directory.
//!
//! The CLI reads `config.yaml` from its root directory, which defaults to
//! `$DEFRA_ROOTDIR` and then `~/.defradb`. A test that spawns it without
//! `--rootdir` would load the developer's own config, so every spawn goes
//! through [`cli_command`]. Go's `defradb` ignores `DEFRA_ROOTDIR`, so the
//! flag is the one form both binaries honour.

use std::ffi::OsStr;
use std::ops::{Deref, DerefMut};
use std::process::Command;

use tempfile::TempDir;

/// A CLI invocation and its private root. When spawning asynchronously,
/// keep this binding until the child has exited.
pub struct CliCommand {
    command: Command,
    _rootdir: TempDir,
}

impl Deref for CliCommand {
    type Target = Command;

    fn deref(&self) -> &Command {
        &self.command
    }
}

impl DerefMut for CliCommand {
    fn deref_mut(&mut self) -> &mut Command {
        &mut self.command
    }
}

/// Run with an empty root, never the user's config or a previous fixture's.
/// Commands that act on a node's own files use that node's directory instead.
pub fn cli_command<B>(binary: B) -> CliCommand
where
    B: AsRef<OsStr>,
{
    let rootdir = tempfile::tempdir().expect("create an empty CLI root");
    let mut command = Command::new(binary);
    command.arg("--rootdir").arg(rootdir.path());
    CliCommand {
        command,
        _rootdir: rootdir,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rootdir_arg(command: &Command) -> std::path::PathBuf {
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args[0], "--rootdir");
        args[1].into()
    }

    #[test]
    fn command_roots_are_empty_private_and_cleaned_up() {
        let first = cli_command("defra");
        let old = rootdir_arg(&first);
        let config = old.join("config.yaml");
        std::fs::write(&config, "log: [").unwrap();

        let second = cli_command("defra");
        let clean = rootdir_arg(&second);
        assert_ne!(clean, old);
        assert!(clean.read_dir().unwrap().next().is_none());
        drop(second);
        assert!(!clean.exists());
        assert_eq!(std::fs::read_to_string(config).unwrap(), "log: [");
        drop(first);
        assert!(!old.exists());
    }
}
