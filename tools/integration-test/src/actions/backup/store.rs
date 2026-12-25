//! Store backups (`defra.backup.store`): created, listed and purged on a
//! running node through the client under test, and restored offline with no
//! node running.

use std::path::Path;
use std::sync::Arc;

use db::backup::ListedStoreBackup;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::client_type::ClientType;
use crate::clients::defradb_offline;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// A backup as the scenario expects it: its id and whether it copied any
/// file, the rest (its time, its sizes) left out; or its id and why its
/// description does not read.
fn described(backup: &ListedStoreBackup) -> Value {
    match backup {
        ListedStoreBackup::Readable(backup) => {
            json!({ "id": backup.id, "copied": backup.files > 0 && backup.bytes > 0 })
        }
        ListedStoreBackup::Unreadable { id, error } => json!({ "id": id, "error": error }),
    }
}

/// A listing as the scenario expects it: each backup's id, and its error
/// when its description does not read.
fn listing(backups: &[ListedStoreBackup]) -> Value {
    backups
        .iter()
        .map(|backup| match backup {
            ListedStoreBackup::Readable(backup) => json!({ "id": backup.id }),
            ListedStoreBackup::Unreadable { id, error } => json!({ "id": id, "error": error }),
        })
        .collect()
}

/// What the CLI printed, read as `T`.
fn printed<T>(value: Value) -> crate::Result<T>
where
    T: serde::de::DeserializeOwned,
{
    serde_json::from_value(value).map_err(|error| Failure::operation(error.to_string()))
}

/// The `storage.backupCreate` op: backs the node's store up into its backup
/// directory, answered with `{"id", "copied"}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateStoreBackup {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for CreateStoreBackup {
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
        let identity = self.common.client_identity(Self::name())?;
        let name = self.common.node();
        let backup = match state.client_type() {
            ClientType::InProcess => {
                let node = state.node_on(name)?;
                let scope = state.scope_as(None, identity);
                state
                    .block_on(scope.scoped(&node).create_store_backup())
                    .map_err(|error| Failure::operation(error.to_string()))?
            }
            ClientType::RustHttp => state
                .http_as(name, identity, |client| async move {
                    client.store_backup_create().await
                })?
                .map_err(|error| Failure::operation(error.to_string()))?,
            ClientType::Cli => printed(
                state
                    .defra_client_as_harness(name, None, identity, &["storage", "backup", "create"])
                    .map_err(Failure::operation)?,
            )?,
            client => {
                return Err(Failure::unsupported(format!(
                    "{} under {client:?}",
                    Self::name()
                )))
            }
        };
        Ok(described(&backup))
    }
}

impl Action for CreateStoreBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// The `storage.backupList` op: every backup in the node's backup directory,
/// oldest first, each as `{"id"}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListStoreBackups {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ListStoreBackups {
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
        let identity = self.common.client_identity(Self::name())?;
        let name = self.common.node();
        let backups: Vec<ListedStoreBackup> = match state.client_type() {
            ClientType::InProcess => {
                let node = state.node_on(name)?;
                let scope = state.scope_as(None, identity);
                state
                    .block_on(scope.scoped(&node).list_store_backups())
                    .map_err(|error| Failure::operation(error.to_string()))?
            }
            ClientType::RustHttp => state
                .http_as(name, identity, |client| async move {
                    client.store_backup_list().await
                })?
                .map_err(|error| Failure::operation(error.to_string()))?,
            ClientType::Cli => printed(
                state
                    .defra_client_as_harness(name, None, identity, &["storage", "backup", "list"])
                    .map_err(Failure::operation)?,
            )?,
            client => {
                return Err(Failure::unsupported(format!(
                    "{} under {client:?}",
                    Self::name()
                )))
            }
        };
        Ok(listing(&backups))
    }
}

impl Action for ListStoreBackups {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// The `storage.backupPurge` op: deletes every backup in the node's backup
/// directory but the `keep` newest, answered with `{}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeStoreBackups {
    pub keep: usize,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for PurgeStoreBackups {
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
        let identity = self.common.client_identity(Self::name())?;
        let name = self.common.node();
        let keep = self.keep;
        match state.client_type() {
            ClientType::InProcess => {
                let node = state.node_on(name)?;
                let scope = state.scope_as(None, identity);
                state
                    .block_on(scope.scoped(&node).purge_store_backups(keep))
                    .map_err(|error| Failure::operation(error.to_string()))?
            }
            ClientType::RustHttp => state
                .http_as(name, identity, move |client| async move {
                    client.store_backup_purge(keep).await
                })?
                .map_err(|error| Failure::operation(error.to_string()))?,
            ClientType::Cli => {
                let keep = keep.to_string();
                state
                    .defra_client_as_harness(
                        name,
                        None,
                        identity,
                        &["storage", "backup", "purge", "--keep", &keep],
                    )
                    .map_err(Failure::operation)?;
            }
            client => {
                return Err(Failure::unsupported(format!(
                    "{} under {client:?}",
                    Self::name()
                )))
            }
        }
        Ok(json!({}))
    }
}

impl Action for PurgeStoreBackups {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// The `storage.backupRestore` op: restores a backup from the node's backup
/// directory with no node involved, as `defradb storage restore` does (the
/// binary itself under the CLI), answered with `{"restored": <id>}`. Into a
/// new directory, which then becomes the node's store, so a `Start` starts
/// it on the restored store; or, with `intoNodeStore`, into the node's own
/// store directory, running or stopped.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreStoreBackup {
    /// The backup to restore; the newest readable one when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// Restore into the node's own store directory.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub into_node_store: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for RestoreStoreBackup {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run_mut(&self, state: &mut State) -> crate::Result<Value> {
        self.common.plain(Self::name())?;
        let name = self.common.node();
        let spec = state.spec_of(name)?;
        if !spec.built_here(state.client_type()) {
            return Err(Failure::unsupported(format!(
                "{} on a node in a process of its own, whose store and backups its own config places",
                Self::name()
            )));
        }
        let missing = |what: &str| Failure::operation(format!("node {name} has no {what}"));
        let from = spec
            .backups
            .as_ref()
            .ok_or_else(|| missing("backup directory"))?
            .path()
            .to_owned();
        let (into, fresh) = match self.into_node_store {
            true => {
                let dir = spec
                    .dir
                    .as_ref()
                    .ok_or_else(|| missing("store directory"))?;
                (dir.path().to_owned(), None)
            }
            false => {
                let fresh = Arc::new(
                    tempfile::tempdir().map_err(|error| Failure::operation(error.to_string()))?,
                );
                (fresh.path().to_owned(), Some(fresh))
            }
        };
        let restored = match state.client_type() {
            ClientType::Cli => self.restore_with_the_binary(&from, &into)?,
            _ => storage::restore_store_backup(
                &from,
                self.id,
                &into,
                &storage::RegolithStoreOptions::default(),
            )
            .map_err(|error| Failure::operation(error.to_string()))?,
        };
        if let Some(fresh) = fresh {
            state.spec_of_mut(name)?.dir = Some(fresh);
        }
        Ok(json!({ "restored": restored }))
    }
}

impl RestoreStoreBackup {
    /// `defradb storage restore`, the id it printed.
    fn restore_with_the_binary(&self, from: &Path, into: &Path) -> crate::Result<u64> {
        let (from, into) = (from.to_string_lossy(), into.to_string_lossy());
        let id = self.id.map(|id| id.to_string());
        let mut args = vec![
            "storage",
            "restore",
            "--from",
            from.as_ref(),
            "--into",
            into.as_ref(),
        ];
        if let Some(id) = &id {
            args.extend(["--id", id.as_str()]);
        }
        let printed = defradb_offline(&args).map_err(Failure::operation)?;
        let printed = printed.as_str().unwrap_or_default();
        printed
            .strip_prefix("restored store backup ")
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|id| id.parse().ok())
            .ok_or_else(|| Failure::operation(format!("unexpected restore output: {printed}")))
    }
}

impl Action for RestoreStoreBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Leaves the node's stopped store directory as a store restore killed part
/// way into it does: marked as being restored, the mark storage's restore
/// writes first and removes last (`defra.backup.store.restore.live`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CutStoreRestoreShort {
    #[serde(flatten)]
    pub common: Common,
}

impl Op for CutStoreRestoreShort {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &Value::Null
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run_mut(&self, state: &mut State) -> crate::Result<Value> {
        let name = self.common.node();
        let spec = state.spec_of(name)?;
        if !spec.built_here(state.client_type()) {
            return Err(Failure::unsupported(format!(
                "{} on a node in a process of its own, whose store its own config places",
                Self::name()
            )));
        }
        let dir = spec
            .dir
            .as_ref()
            .ok_or_else(|| Failure::operation(format!("node {name} keeps no store on disk")))?;
        let mark = dir.path().join(storage::STORE_RESTORE_MARKER);
        std::fs::write(&mark, b"")
            .map_err(|e| Failure::operation(format!("write {}: {e}", mark.display())))?;
        Ok(json!({}))
    }
}

impl Action for CutStoreRestoreShort {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
