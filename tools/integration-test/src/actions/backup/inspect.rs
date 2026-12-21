use std::path::PathBuf;

use super::files::{identities, inspect_printed, signer, summary};
use crate::clients::{defradb_offline, CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `backup.inspect` op: `defradb backup inspect` of a backup the test
/// wrote, with no node, answered with what it holds (see
/// `files::summary`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectBackup {
    /// The backup by the name it was kept under; the default one when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// Copied from this host path to the backup file before it is read, for a
    /// backup another tool wrote (`tools/go-convert`'s fixtures).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_from: Option<String>,
    /// The age identity file's text that opens an encrypted backup
    /// (`defra.backup.car.encrypt.keys`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// The passphrase that opens an encrypted backup
    /// (`defra.backup.car.encrypt.passphrase`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
    /// Answer the seal's signer, the DID `sealed by:` names, as `sealedBy`;
    /// for a file with no seal it is null (`defra.backup.car.seal.verify`).
    #[serde(default)]
    pub signer: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for InspectBackup {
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
        let keys = identities(state, self.identity.as_deref(), self.passphrase.as_deref())?;
        let printed = inspect_printed(&self.path(state)?, keys)?;
        let mut summary = summary(&printed)?;
        if self.signer {
            summary["sealedBy"] = json!(signer(&printed));
        }
        Ok(summary)
    }
}

impl InspectBackup {
    /// The file the inspection reads, first copied from `copy_from` when the
    /// action gives it.
    fn path(&self, state: &State) -> crate::Result<PathBuf> {
        let path = state.backups.path(&self.file, false)?;
        if let Some(source) = &self.copy_from {
            std::fs::copy(source, &path).map_err(|e| {
                Failure::operation(format!("failed to copy {source} to the backup file: {e}"))
            })?;
        }
        Ok(path)
    }
}

impl Action for InspectBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Inspecting reads a file on the test's own host, whichever client reaches
/// the node.
impl HttpRun for InspectBackup {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl CliRun for InspectBackup {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let path = action.path(state)?;
            let file = path.to_string_lossy().into_owned();
            let mut args: Vec<String> = vec!["backup".into(), "inspect".into(), file];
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
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let printed = defradb_offline(&args).map_err(Failure::operation)?;
            let printed = printed.as_str().unwrap_or_default();
            let mut summary = summary(printed)?;
            if action.signer {
                summary["sealedBy"] = json!(signer(printed));
            }
            Ok(summary)
        });
    }
}
