use std::path::PathBuf;

use super::files::{backup_failure, identities, inspect_file_with};
use crate::clients::{defradb_offline, CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

/// The `backup.compact` op: a chain of backups the test wrote compacted into
/// one full backup (`defra.backup.car.compact`), with no node, answered with
/// what the compacted file holds (`files::summary`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactBackup {
    /// The chain by the names its files were kept under, full backup first.
    pub files: Vec<String>,
    /// The name the compacted file is written under; `compacted.car` when
    /// empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// Write it under a directory that does not exist.
    pub missing_file: bool,
    /// The age identity file's text that opens an encrypted chain
    /// (`defra.backup.car.encrypt.keys`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// The passphrase that opens an encrypted chain
    /// (`defra.backup.car.encrypt.passphrase`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
    /// Write the chain's encryption keys into the plaintext backup. A chain
    /// that holds one is refused without it
    /// (`defra.backup.car.compact`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_keys: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for CompactBackup {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let (paths, output) = self.paths(state)?;
        struct Memory(Vec<u8>);

        #[async_trait::async_trait]
        impl db::backup::Emit for Memory {
            async fn write(&mut self, chunk: &[u8]) -> db::Result<()> {
                self.0.extend_from_slice(chunk);
                Ok(())
            }
        }
        let mut memory = Memory(Vec::new());
        let keys = identities(state, self.identity.as_deref(), self.passphrase.as_deref())?;
        state
            .block_on(db::backup::compact(
                &paths,
                keys,
                self.include_keys,
                &mut memory,
                None,
            ))
            .map_err(backup_failure)?;
        std::fs::write(&output, memory.0)
            .map_err(|e| Failure::operation(format!("failed to create file: {e}")))?;
        // The compaction runs with no node, so it has no identity to seal
        // with: its file is unsealed (`defra.backup.car.seal`).
        inspect_file_with(&output, None)
    }
}

impl Action for CompactBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl CompactBackup {
    /// The chain's files and the file the compacted backup is written to.
    fn paths(&self, state: &State) -> crate::Result<(Vec<PathBuf>, PathBuf)> {
        let name = match self.file.is_empty() {
            true => "compacted.car",
            false => self.file.as_str(),
        };
        let paths = self
            .files
            .iter()
            .map(|file| state.backups.path(file, false))
            .collect::<crate::Result<Vec<_>>>()?;
        Ok((paths, state.backups.path(name, self.missing_file)?))
    }
}

/// Compacting reads files on the test's own host, whichever client reaches the
/// node: the offline command runs in this process too.
impl HttpRun for CompactBackup {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl CliRun for CompactBackup {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let (paths, output) = action.paths(state)?;
            let mut args: Vec<String> = vec!["backup".into(), "compact".into()];
            args.extend(paths.iter().map(|path| path.to_string_lossy().into_owned()));
            args.push("--output".into());
            args.push(output.to_string_lossy().into_owned());
            let identity_file = action
                .identity
                .as_ref()
                .map(|text| state.backups.key("identity.txt", text))
                .transpose()?;
            let identity_file = identity_file.map(|path| path.to_string_lossy().into_owned());
            if let Some(identity_file) = &identity_file {
                args.extend(["--identity".into(), identity_file.clone()]);
            }
            let passphrase = action
                .passphrase
                .as_ref()
                .map(|text| state.backups.key("passphrase.txt", text))
                .transpose()?;
            let passphrase = passphrase.map(|path| path.to_string_lossy().into_owned());
            if let Some(passphrase) = &passphrase {
                args.extend(["--passphrase-file".into(), passphrase.clone()]);
            }
            if action.include_keys {
                args.push("--include-keys".into());
            }
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            defradb_offline(&args).map_err(Failure::operation)?;
            inspect_file_with(&output, None)
        });
    }
}
