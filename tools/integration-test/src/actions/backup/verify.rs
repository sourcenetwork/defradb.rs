use std::path::PathBuf;

use super::files::backup_failure;
use crate::clients::{defradb_offline, CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `backup.verify` op: `defradb backup verify` over backups the test
/// wrote, with no node, answered with how many files verified
/// (`{"verified": n}`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyBackup {
    /// The backups by the names they were kept under, in order; the one
    /// default backup when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Copied from this host path to the backup file before it is read, for a
    /// backup another tool wrote (`tools/go-convert`'s fixtures).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_from: Option<String>,
    /// Verify every block's signature too.
    pub signatures: bool,
    /// Require the files to form one chain, in order.
    pub chain: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    /// A reference is resolved before the op runs, so the text here is plain
    /// and its whole value is the error's (`scenario::run`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<Text>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for VerifyBackup {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        // The text `scenario::run` resolved from the captures, or the error is
        // never matched: a `$ref` left unresolved reads as an empty string.
        self.expected_error
            .as_ref()
            .map(Text::as_str)
            .filter(|text| !text.is_empty())
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let mut verifier = match self.chain {
            true => db::backup::Verifier::chain(self.signatures),
            false => db::backup::Verifier::new(self.signatures),
        };
        let paths = self.paths(state)?;
        let base = paths.first().cloned();
        for path in &paths {
            let bytes = std::fs::read(path)
                .map_err(|e| Failure::operation(format!("failed to open file: {e}")))?;
            let mut file = verifier.file().map_err(backup_failure)?;
            // A chain's break names the file and the base, as the command
            // prints it (`defra.backup.car.verify.chain`), and a file is
            // checked as it arrives: its header names the break.
            let base = base.as_deref().unwrap_or(path.as_path());
            let failure = |error: db::Error| match &error {
                db::Error::Backup(db::backup::BackupError::Chain(chain)) => {
                    Failure::operation(chain.message(path, base))
                }
                _ => backup_failure(error),
            };
            file.feed(&bytes).map_err(failure)?;
            file.finish().map_err(failure)?;
        }
        Ok(json!({ "verified": paths.len() }))
    }
}

impl Action for VerifyBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl VerifyBackup {
    fn paths(&self, state: &State) -> crate::Result<Vec<PathBuf>> {
        let paths = match self.files.is_empty() {
            true => vec![state.backups.path("", false)?],
            false => self
                .files
                .iter()
                .map(|name| state.backups.path(name, false))
                .collect::<crate::Result<Vec<_>>>()?,
        };
        if let Some(source) = &self.copy_from {
            let [path] = paths.as_slice() else {
                return Err(Failure::operation(
                    "copyFrom names one backup file, not several".into(),
                ));
            };
            std::fs::copy(source, path).map_err(|e| {
                Failure::operation(format!("failed to copy {source} to the backup file: {e}"))
            })?;
        }
        Ok(paths)
    }
}

/// Verifying reads files on the test's own host, whichever client reaches
/// the node.
impl HttpRun for VerifyBackup {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl CliRun for VerifyBackup {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let paths: Vec<String> = action
                .paths(state)?
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect();
            let mut args = vec!["backup", "verify"];
            args.extend(paths.iter().map(String::as_str));
            if action.signatures {
                args.push("--signatures");
            }
            if action.chain {
                args.push("--chain");
            }
            let printed = defradb_offline(&args).map_err(Failure::operation)?;
            let verified = printed
                .as_str()
                .unwrap_or_default()
                .lines()
                .filter(|line| line.starts_with("ok "))
                .count();
            Ok(json!({ "verified": verified }))
        });
    }
}
