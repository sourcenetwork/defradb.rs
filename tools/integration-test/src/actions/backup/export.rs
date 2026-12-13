use std::io::Write;
use std::path::PathBuf;

use super::file::refuse_go;
use super::files::inspect_file;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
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
    pub expected_error: Option<String>,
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
        self.expected_error.as_deref()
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
        if !self.parents.is_empty() {
            let parents: Vec<PathBuf> = self
                .parents
                .iter()
                .map(|name| state.backups.path(name, false))
                .collect::<crate::Result<Vec<_>>>()?;
            let headers = state
                .block_on(db::backup::read_headers(&parents))
                .map_err(|e| Failure::operation(e.to_string()))?;
            let sources = db::backup::file_sources(&parents);
            options.parent = Some(db::backup::ChainInput::new(headers, sources));
        }
        let node = state.node_on(self.common.node())?;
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
                while let Some(chunk) = stream.next().await? {
                    file.write_all(&chunk)
                        .map_err(|e| format!("failed to write file: {e}"))?;
                }
                Ok::<(), Box<dyn std::error::Error>>(())
            })
            .map_err(|e| Failure::operation(e.to_string()))?;
        inspect_file(&path)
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
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client
                        .backup_export(&file, &collections, include_keys, &parents)
                        .await
                })?
                .map_err(|e| Failure::operation(e.to_string()))?;
            inspect_file(&path)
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
            state
                .defra_client_as_harness(action.common.node(), None, identity, &args)
                .map_err(Failure::operation)?;
            inspect_file(&path)
        });
    }
}
