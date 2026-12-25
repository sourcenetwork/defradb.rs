//! Block backups taken from a peer and sent to one
//! (`defra.net.p2p_rpc.backup`). Only an embedding application calls a peer,
//! so these run under the in-process client.

use std::io::Write;
use std::path::PathBuf;

use crate::actions::backup::files::inspect_file_with;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use defra_p2p_adapter::rpc::{BackupExportRequest, CallError, RpcClient};
use futures::{stream, Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::call::{peer_client, refusal};
use super::support::failed;

/// How many bytes of a file go in one piece when the action names none.
const PIECE: usize = 1 << 16;

/// Writes a block backup of `target`, taken over P2P by this node, to the
/// file the test keeps under `file`, and answers what the file holds, as
/// [`ExportBackup`](crate::actions::ExportBackup) does. With `parents` it is an
/// incremental backup of the files kept under those names, full backup first:
/// the chain is sent with the request, as the HTTP export takes it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportFromPeer {
    pub target: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collections: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parents: Vec<String>,
    /// The file must be at least this many bytes.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub min_bytes: u64,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    /// The `status`, `code` and write `outcome` of the peer's refusal, as
    /// [`CallPeer`](super::CallPeer) checks them.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_refusal: Value,
    #[serde(flatten)]
    pub common: Common,
}

fn is_zero(bytes: &u64) -> bool {
    *bytes == 0
}

impl Op for ExportFromPeer {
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
        let client = peer_client(state, &self.common, Self::name(), &self.target, None)?;
        let path = state.backups.path(&self.file, false)?;
        let request = BackupExportRequest {
            collections: self.collections.clone(),
            ..Default::default()
        };
        let parents = self
            .parents
            .iter()
            .map(|name| state.backups.path(name, false))
            .collect::<crate::Result<Vec<_>>>()?;
        state.block_on(self.write(&client, request, &parents, &path))?;
        inspect_file_with(&path, None)
    }
}

impl ExportFromPeer {
    async fn write(
        &self,
        client: &RpcClient,
        request: BackupExportRequest,
        parents: &[PathBuf],
        path: &std::path::Path,
    ) -> crate::Result<()> {
        let refused = |error: CallError| refusal(&self.expected_refusal, error);
        let mut export = match parents.is_empty() {
            true => client.export_backup(request).await,
            false => {
                let body = chain_body(&request, parents).await?;
                client.export_backup_chain(pieces(body, PIECE)).await
            }
        }
        .map_err(refused)?;
        let mut file = std::fs::File::create(path)
            .map_err(|e| Failure::operation(format!("failed to create file: {e}")))?;
        while let Some(piece) = export.next().await {
            file.write_all(&piece.map_err(refused)?)
                .map_err(|e| Failure::operation(format!("failed to write file: {e}")))?;
        }
        let length = file
            .metadata()
            .map_err(|e| Failure::operation(format!("failed to measure file: {e}")))?
            .len();
        if length < self.min_bytes {
            Err(Failure::operation(format!(
                "the exported file is {length} bytes, fewer than the {} expected",
                self.min_bytes
            )))?;
        }
        Ok(())
    }
}

impl Action for ExportFromPeer {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Sends the backup the test kept under `file` to `target`, which imports it,
/// and answers `{}` once the peer has recorded it. The upload declares its
/// length unless `undeclared`, so a node with a size cap can refuse it before
/// it reads a byte.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportToPeer {
    pub target: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// Written to the file first, in place of a backup: a file that is not one.
    #[serde(rename = "content", default, skip_serializing_if = "String::is_empty")]
    pub import_content: String,
    /// Declares no length.
    #[serde(default)]
    pub undeclared: bool,
    /// The upload's source fails once this many bytes were sent: a cut upload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_after: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub piece: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_refusal: Value,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ImportToPeer {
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
        let client = peer_client(state, &self.common, Self::name(), &self.target, None)?;
        let path = state.backups.path(&self.file, false)?;
        if !self.import_content.is_empty() {
            std::fs::write(&path, &self.import_content)
                .map_err(|e| Failure::operation(format!("failed to create file: {e}")))?;
        }
        let mut bytes = std::fs::read(&path)
            .map_err(|e| Failure::operation(format!("failed to open file: {e}")))?;
        let length = (!self.undeclared).then_some(bytes.len() as u64);
        if let Some(sent) = self.cut_after {
            bytes.truncate(sent);
        }
        let piece = self.piece.unwrap_or(PIECE).max(1);
        let cut: Option<Result<Vec<u8>, String>> = self
            .cut_after
            .map(|_| Err("the test cut the upload".to_owned()));
        let sent = pieces(bytes, piece).chain(stream::iter(cut));
        state
            .block_on(client.import_backup(length, sent))
            .map(|()| json!({}))
            .map_err(|error| refusal(&self.expected_refusal, error))
    }
}

impl Action for ImportToPeer {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// `bytes` in pieces of `size`.
fn pieces(bytes: Vec<u8>, size: usize) -> impl Stream<Item = Result<Vec<u8>, String>> + Send {
    let pieces: Vec<_> = bytes.chunks(size).map(|piece| Ok(piece.to_vec())).collect();
    stream::iter(pieces)
}

/// The body an incremental export on top of `parents` sends: its request and
/// the chain's headers, then each parent's entries, as the CLI spools them
/// (`defra.backup.car.incremental`).
async fn chain_body(request: &BackupExportRequest, parents: &[PathBuf]) -> crate::Result<Vec<u8>> {
    let chain = db::backup::read_chain(parents, None, None)
        .await
        .map_err(failed)?;
    let chained = db::backup::ChainRequest {
        request: json!({ "collections": request.collections, "includeKeys": request.include_keys }),
        parents: chain
            .headers
            .iter()
            .map(db::backup::ParentHeader::from)
            .collect(),
    };
    let mut spool = db::backup::ChainSpool::temp().await.map_err(failed)?;
    let framed = serde_json::to_vec(&chained).map_err(failed)?;
    db::backup::write_request(&mut spool, &framed)
        .await
        .map_err(failed)?;
    for source in &chain.sources {
        db::backup::write_source(source.as_ref(), &mut spool)
            .await
            .map_err(failed)?;
    }
    db::backup::write_end(&mut spool).await.map_err(failed)?;
    let length = spool.file().metadata().await.map_err(failed)?.len();
    let (read, body) = spool
        .file()
        .read_at_owned(Vec::with_capacity(length as usize), 0)
        .await;
    read.map_err(failed)?;
    Ok(body)
}
