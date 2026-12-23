use std::path::PathBuf;

use super::files::{backup_failure, identities, plain};
use crate::clients::{defradb_offline, CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `backup.verify` op: `defradb backup verify` over backups the test
/// wrote, with no node, answered with how many files verified and each file's
/// seal (`{"verified": n, "sealed": [did or null, ...]}`,
/// `defra.backup.car.seal.verify`).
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
    /// Require every file's trailer seal to be signed by this DID
    /// (`defra.backup.car.seal.verify`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer: Option<Text>,
    /// Answer each file's seal, the signer's DID or `null` for an unsealed
    /// file, as `sealed` (`defra.backup.car.seal.verify`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sealed: bool,
    /// The age identity file's text that opens an encrypted file
    /// (`defra.backup.car.encrypt.keys`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// The passphrase that opens an encrypted file
    /// (`defra.backup.car.encrypt.passphrase`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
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
        if let Some(signer) = &self.signer {
            verifier = verifier.signed_by(signer.as_str().to_owned());
        }
        let paths = self.paths(state)?;
        let keys = identities(state, self.identity.as_deref(), self.passphrase.as_deref())?;
        let base = paths.first().cloned();
        let mut sealed = Vec::with_capacity(paths.len());
        for path in &paths {
            // A chain may mix encryption (`defra.backup.car.encrypt`): a file
            // read as one of its members is not refused for a key it does not
            // need.
            let bytes = plain(path, keys.clone(), self.chain)?;
            let mut file = verifier.file().map_err(backup_failure)?;
            // A chain's break names the file and the base, as the command
            // prints it (`defra.backup.car.verify.chain`), and a file is
            // checked as it arrives: its header names the break.
            let base = base.as_deref().unwrap_or(path.as_path());
            let failure = |error: db::Error| match &error {
                db::Error::Backup(backup) if db::backup::seal_refusal(backup, path).is_some() => {
                    let refusal = db::backup::seal_refusal(backup, path).unwrap_or_default();
                    Failure::operation(refusal)
                }
                db::Error::Backup(db::backup::BackupError::Chain(chain)) => {
                    Failure::operation(chain.message(path, base))
                }
                _ => backup_failure(error),
            };
            file.feed(&bytes).map_err(failure)?;
            sealed.push(json!(file.finish().map_err(failure)?.1));
        }
        match self.sealed {
            true => Ok(json!({ "verified": paths.len(), "sealed": sealed })),
            false => Ok(json!({ "verified": paths.len() })),
        }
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
            if let Some(signer) = &action.signer {
                args.extend(["--signer", signer.as_str()]);
            }
            let identity_file = action
                .identity
                .as_ref()
                .map(|text| state.backups.key("identity.txt", text))
                .transpose()?;
            let identity_file = identity_file.map(|path| path.to_string_lossy().into_owned());
            if let Some(identity_file) = &identity_file {
                args.extend(["--identity", identity_file.as_str()]);
            }
            let passphrase = action
                .passphrase
                .as_ref()
                .map(|text| state.backups.key("passphrase.txt", text))
                .transpose()?;
            let passphrase = passphrase.map(|path| path.to_string_lossy().into_owned());
            if let Some(passphrase) = &passphrase {
                args.extend(["--passphrase-file", passphrase.as_str()]);
            }
            let printed = defradb_offline(&args).map_err(Failure::operation)?;
            let printed = printed.as_str().unwrap_or_default();
            let verified = printed
                .lines()
                .filter(|line| line.starts_with("ok "))
                .count();
            let sealed: Vec<Value> = printed
                .lines()
                .filter_map(|line| line.strip_prefix("ok "))
                .map(|line| match line.rsplit_once(" sealed by ") {
                    Some((_, did)) => json!(did),
                    None => Value::Null,
                })
                .collect();
            match action.sealed {
                true => Ok(json!({ "verified": verified, "sealed": sealed })),
                false => Ok(json!({ "verified": verified })),
            }
        });
    }
}
