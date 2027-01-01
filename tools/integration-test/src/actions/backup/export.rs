use std::io::Write;
use std::path::PathBuf;

use super::file::refuse_go;
use super::files::{backup_failure, identities as keyed, inspect_file_with};
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use futures::future::{select, Either};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

/// The `backup.export` op: a block backup written to a file the test keeps
/// under `file`, answered with what the file holds (see
/// `files::summary`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportBackup {
    pub collections: Vec<String>,
    pub include_keys: bool,
    /// The name later actions read the backup by; `backup.car` when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// Write it under a directory that does not exist.
    pub missing_file: bool,
    /// The parent files by the names they were kept under, full backup first,
    /// for an incremental backup.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parents: Vec<String>,
    /// Walk every history links-first, the shape a history whose links break
    /// the key order gets: a test drives the incremental's filter on the
    /// `Shape::Unordered` write path, which a node's own writes never make
    /// (`defra.backup.car.incremental.contents`).
    #[serde(default)]
    pub force_unordered: bool,
    /// Encrypt the file to these `age1…` recipients as it is written
    /// (`defra.backup.car.encrypt.recipients`), a key file of one recipient a
    /// line.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub encrypt_to: Vec<String>,
    /// Encrypt the file with this passphrase as it is written
    /// (`defra.backup.car.encrypt.passphrase`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
    /// The age identity file's text that opens the parent files, when they are
    /// encrypted; a file of `AGE-SECRET-KEY-1…` lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// A GraphQL request run on the node while the export, its snapshot
    /// taken, is held at its first document check
    /// (`crate::export_hold`): what it writes is not in the export's
    /// snapshot (`defra.backup.car.export.snapshot`). Only the in-process
    /// client holds the export there.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub meanwhile: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<Text>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ExportBackup {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_ref().map(Text::as_str)
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let identity = self.common.client_identity(Self::name())?;
        let path = self.path(state)?;
        let mut options = db::backup::ExportOptions {
            collections: self.collections.clone(),
            include_keys: self.include_keys,
            force_unordered: self.force_unordered,
            ..Default::default()
        };
        let identities = if self.parents.is_empty() {
            None
        } else {
            keyed(state, self.identity.as_deref(), self.passphrase.as_deref())?
        };
        let node = state.node_on(self.common.node())?;
        let pool = node.database().pool().cloned();
        if !self.parents.is_empty() {
            let parents: Vec<PathBuf> = self
                .parents
                .iter()
                .map(|name| state.backups.path(name, false))
                .collect::<crate::Result<Vec<_>>>()?;
            let chain = state
                .block_on(db::backup::read_chain(
                    &parents,
                    identities.as_ref(),
                    pool.as_ref(),
                ))
                .map_err(|e| Failure::operation(e.to_string()))?;
            options.parent = Some(chain);
        }
        let cipher = self.cipher(state)?;
        // An encrypted file carries the encryption blocks by default: its keys
        // are sealed by the file's own encryption (`defra.backup.car.encrypt`).
        options.include_keys |= cipher.is_some();
        let scope = state.scope_as(None, identity);
        let hold = match self.meanwhile.is_empty() {
            true => None,
            false => Some(state.node(self.common.node())?.spec.export_hold.arm()),
        };
        state
            .block_on(async {
                let scoped = scope.scoped(&node);
                let export = scoped.export_backup(options);
                let mut stream = match &hold {
                    None => export.await?,
                    Some(hold) => {
                        // The export took its snapshot and waits at its first
                        // document check: the write commits before the export
                        // writes any document.
                        let mut export = Box::pin(export);
                        if let Either::Left((answer, _)) =
                            select(export.as_mut(), Box::pin(hold.held.wait())).await
                        {
                            hold.open();
                            answer?;
                            return Err("the export checked no document: the meanwhile \
                                        request has no moment to run in"
                                .into());
                        }
                        let request = query::QueryRequest::new(self.meanwhile.as_str());
                        let response = scope.on(&node).execute_request(request).await;
                        hold.open();
                        if !response.errors.is_empty() {
                            return Err(format!(
                                "the meanwhile request failed: {:?}",
                                response.errors
                            )
                            .into());
                        }
                        export.await?
                    }
                };
                let mut file = std::fs::File::create(&path)
                    .map_err(|e| format!("failed to create file: {e}"))?;
                let mut encrypted = match &cipher {
                    Some(cipher) => Some(db::backup::encrypt(pool.as_ref(), cipher).await?),
                    None => None,
                };
                while let Some(chunk) = stream.next().await? {
                    let bytes = match &mut encrypted {
                        Some(encrypted) => encrypted.write(chunk).await?,
                        None => chunk,
                    };
                    file.write_all(&bytes)
                        .map_err(|e| format!("failed to write file: {e}"))?;
                }
                if let Some(encrypted) = encrypted {
                    file.write_all(&encrypted.finish().await?)
                        .map_err(|e| format!("failed to write file: {e}"))?;
                }
                Ok::<(), Box<dyn std::error::Error>>(())
            })
            .map_err(|e| Failure::operation(e.to_string()))?;
        inspect_file_with(&path, self.inspect_keys(state)?)
    }
}

impl Action for ExportBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl ExportBackup {
    fn path(&self, state: &State) -> crate::Result<PathBuf> {
        state.backups.path(&self.file, self.missing_file)
    }

    /// The credentials the output is read with, which are not its parents':
    /// the passphrase when the file is passphrase-encrypted, the identity when
    /// it is encrypted to one, and none when it is plaintext
    /// (`defra.backup.car.encrypt`).
    ///
    /// An identity that opens a parent opens no plaintext output, and
    /// `Identities::load` drops a passphrase when an identity is given, so the
    /// parent credentials would refuse an output the action wrote.
    fn inspect_keys(&self, state: &State) -> crate::Result<Option<db::backup::Identities>> {
        if self.cipher(state)?.is_none() {
            return Ok(None);
        }
        match &self.passphrase {
            Some(passphrase) => keyed(state, None, Some(passphrase)),
            None => keyed(state, self.identity.as_deref(), None),
        }
    }

    /// The cipher the file is written with, when the action encrypts it
    /// (`defra.backup.car.encrypt`): prepared before the export's first byte.
    fn cipher(&self, state: &State) -> crate::Result<Option<db::backup::Cipher>> {
        let passphrase = self
            .passphrase
            .as_ref()
            .map(|text| state.backups.key("passphrase.txt", text))
            .transpose()?;
        let passphrase = db::backup::passphrase(passphrase.as_deref()).map_err(backup_failure)?;
        db::backup::Cipher::parse(&self.encrypt_to, passphrase).map_err(backup_failure)
    }

    /// A chain of parents is a full backup's child: a full backup's export
    /// never names one.
    /// A client that sends the export in one call has no moment between its
    /// start and its first byte to run [`Self::meanwhile`] in.
    fn refuse_meanwhile(&self) -> crate::Result<()> {
        match self.meanwhile.is_empty() {
            true => Ok(()),
            false => Err(Failure::unsupported(
                "backup.export meanwhile: only the in-process client holds the stream",
            )),
        }
    }
}

impl HttpRun for ExportBackup {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            refuse_go(state, Self::name())?;
            action.refuse_meanwhile()?;
            let path = action.path(state)?;
            let (collections, include_keys) = (action.collections.clone(), action.include_keys);
            let parents: Vec<PathBuf> = action
                .parents
                .iter()
                .map(|name| state.backups.path(name, false))
                .collect::<crate::Result<Vec<_>>>()?;
            let file = path.clone();
            let cipher = action.cipher(state)?;
            let include_keys = include_keys || cipher.is_some();
            let parents_keys = if parents.is_empty() {
                None
            } else {
                keyed(
                    state,
                    action.identity.as_deref(),
                    action.passphrase.as_deref(),
                )?
            };
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client
                        .backup_export(
                            &file,
                            &collections,
                            include_keys,
                            &parents,
                            cipher.as_ref(),
                            parents_keys.as_ref(),
                        )
                        .await
                })?
                .map_err(|e| Failure::operation(e.to_string()))?;
            inspect_file_with(&path, action.inspect_keys(state)?)
        });
    }
}

impl CliRun for ExportBackup {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            action.refuse_meanwhile()?;
            let path = action.path(state)?;
            let file = path.to_string_lossy();
            let parents: Vec<PathBuf> = action
                .parents
                .iter()
                .map(|name| state.backups.path(name, false))
                .collect::<crate::Result<Vec<_>>>()?;
            let mut args = vec!["backup", "export", file.as_ref()];
            for collection in &action.collections {
                args.extend(["--collections", collection.as_str()]);
            }
            if action.include_keys {
                args.push("--include-keys");
            }
            let parents: Vec<String> = parents
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect();
            for parent in &parents {
                args.extend(["--parent", parent.as_str()]);
            }
            for recipient in &action.encrypt_to {
                args.extend(["--encrypt-to", recipient.as_str()]);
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
            let identity_file = action
                .identity
                .as_ref()
                .map(|text| state.backups.key("identity.txt", text))
                .transpose()?;
            let identity_file = identity_file.map(|path| path.to_string_lossy().into_owned());
            if let Some(identity_file) = &identity_file {
                args.extend(["--key-identity", identity_file.as_str()]);
            }
            state
                .defra_client_as_harness(action.common.node(), None, identity, &args)
                .map_err(Failure::operation)?;
            inspect_file_with(&path, action.inspect_keys(state)?)
        });
    }
}
