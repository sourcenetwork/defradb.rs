use std::path::PathBuf;

use super::file::refuse_go;
use crate::actions::DeleteNACActorRelationship;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// How many bytes the in-process client pushes at once when the action
/// names no `piece`.
const PIECE: usize = 1 << 20;

/// The `backup.import` op: a block backup the test kept under `file`
/// imported into the node, answered with `{}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportBackup {
    /// The backup by the name it was kept under; the default one when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// Written to the file before the import, in place of a backup the test
    /// exported: a file that is not one.
    #[serde(rename = "content", default, skip_serializing_if = "String::is_empty")]
    pub import_content: String,
    /// Copied from this host path to the backup file before the import, for a
    /// backup another tool wrote (`tools/go-convert`'s fixtures).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_from: Option<String>,
    /// Read it from a directory that does not exist.
    pub missing_file: bool,
    /// The in-process client pushes the file this many bytes at a time, so
    /// a block can arrive split across pushes; 1 MiB when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub piece: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    /// May name captures, such as a CID a [`super::DamageBackup`] kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<Text>,
    /// The error must be `expected_error` whole, past what the CLI and the
    /// HTTP client put before it, not only contain it.
    #[serde(default)]
    pub whole_error: bool,
    /// Revoked once the in-process client has pushed the first piece: a
    /// permission taken away while the import runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoke_after_first_piece: Option<DeleteNACActorRelationship>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ImportBackup {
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
        let bytes = std::fs::read(&path)
            .map_err(|e| Failure::operation(format!("failed to open file: {e}")))?;
        let piece = self.piece.unwrap_or(PIECE).max(1);
        let node = state.node_on(self.common.node())?;
        let scope = state.scope_as(None, identity);
        let mut chunks = bytes.chunks(piece);
        let first = chunks.next().unwrap_or_default();
        let imported = state.block_on(async {
            let mut upload = scope.scoped(&node).import_backup().await?;
            upload.push(first.to_vec()).await?;
            Ok::<_, Box<dyn std::error::Error>>(upload)
        });
        let imported = match (imported, &self.revoke_after_first_piece) {
            (Ok(upload), Some(revoke)) => revoke.run(state).map(|_| upload).map_err(|e| e.into()),
            (imported, _) => imported,
        };
        let imported = imported.and_then(|mut upload| {
            state.block_on(async {
                for chunk in chunks {
                    upload.push(chunk.to_vec()).await?;
                }
                upload.finish().await?;
                Ok::<(), Box<dyn std::error::Error>>(())
            })
        });
        self.whole(
            imported
                .map(|()| json!({}))
                .map_err(|e| Failure::operation(e.to_string())),
        )
    }
}

impl Action for ImportBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl ImportBackup {
    /// The file the import reads: the backup kept under `file`, first
    /// overwritten with `content`, or copied from `copy_from`, when the action
    /// gives one. The two say where the file comes from, so one action cannot
    /// give both.
    fn path(&self, state: &State) -> crate::Result<PathBuf> {
        let path = state.backups.path(&self.file, self.missing_file)?;
        if !self.import_content.is_empty() && self.copy_from.is_some() {
            return Err(Failure::unsupported(
                "backup.import importContent and copyFrom: the file comes from one of them",
            ));
        }
        if !self.import_content.is_empty() {
            std::fs::write(&path, &self.import_content)
                .map_err(|e| Failure::operation(format!("failed to create file: {e}")))?;
        } else if let Some(source) = &self.copy_from {
            std::fs::copy(source, &path).map_err(|e| {
                Failure::operation(format!("failed to copy {source} to the backup file: {e}"))
            })?;
        }
        Ok(path)
    }

    /// Only the in-process client chooses how the file is cut up, and
    /// revokes a permission while it pushes.
    fn refuse_piece(&self) -> crate::Result<()> {
        match (self.piece, &self.revoke_after_first_piece) {
            (None, None) => Ok(()),
            _ => Err(Failure::unsupported(
                "backup.import piece: only the in-process client pushes the file itself",
            )),
        }
    }

    /// `outcome`, with an error that is not `expected_error` whole, under
    /// `whole_error`, turned into an answer: the expected error is then
    /// missing, and the action fails showing the error it got.
    fn whole(&self, outcome: crate::Result<Value>) -> crate::Result<Value> {
        let (true, Some(expected), Err(failure)) =
            (self.whole_error, self.expected_error.as_ref(), &outcome)
        else {
            return outcome;
        };
        let text = failure.to_string();
        // The CLI logs the error, then prints it last as `Error: `; both it
        // and the HTTP client say the server returned it.
        let error = text.lines().rev().find(|line| !line.trim().is_empty());
        let error = error.unwrap_or_default().trim_end();
        let error = error.strip_prefix("Error: ").unwrap_or(error);
        let error = error
            .strip_prefix("server returned error: ")
            .unwrap_or(error);
        match error == expected.as_str() {
            true => outcome,
            false => Ok(json!({ "notTheWholeError": text })),
        }
    }
}

impl HttpRun for ImportBackup {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            refuse_go(state, Self::name())?;
            action.refuse_piece()?;
            let path = action.path(state)?;
            let outcome = state
                .http_as(action.common.node(), identity, |client| async move {
                    client.backup_import(&path).await
                })?
                .map(|()| json!({}))
                .map_err(|e| Failure::operation(e.to_string()));
            action.whole(outcome)
        });
    }
}

impl CliRun for ImportBackup {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            action.refuse_piece()?;
            let path = action.path(state)?;
            let file = path.to_string_lossy();
            let args = ["backup", "import", file.as_ref()];
            action.whole(
                state
                    .defra_client_as_harness(action.common.node(), None, identity, &args)
                    .map(|_| json!({}))
                    .map_err(Failure::operation),
            )
        });
    }
}
