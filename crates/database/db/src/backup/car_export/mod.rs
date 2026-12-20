//! Block backup export (`defra.backup.car.export`): the covered documents
//! with their whole history, their collections' definitions and the state a
//! node needs to rebuild them, as a zstd-framed CAR the caller streams.
//!
//! The export runs as a task on the database's pool, reading one snapshot,
//! and hands the file over a page at a time as its caller asks for it
//! ([`BackupStream`]). Every refusal comes before the first byte.

mod blocks;
mod chain;
mod compact;
mod dag;
mod diff;
mod docs;
mod document;
mod emit;
pub(crate) mod file_chain;
mod pages;
mod run;
mod scope;
mod spool;
mod state;
mod stream;
mod unordered;

use std::sync::Arc;

use defra_core::RequestContext;

pub(crate) use chain::normalized;
pub use chain::{ChainDocs, ChainEntry, ChainHeader, ChainInput, ChainSource};
pub use compact::compact;
pub use emit::Emit;
pub use file_chain::{file_sources, read_chain, read_headers};
pub use spool::{
    write_end, write_file, write_request, write_source, ChainRequest, ChainSpool, ParentHeader,
    SpoolSource,
};
pub use stream::BackupStream;

use crate::DB;

/// What an export covers.
#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    /// The collections to export, each with its chunk collections; every
    /// collection when empty.
    pub collections: Vec<String>,
    /// Write the encryption blocks of encrypted documents, plaintext keys
    /// included. Without it, an export that reaches one is refused.
    pub include_keys: bool,
    /// The parent chain, when this is an incremental backup
    /// (`defra.backup.car.incremental`): its headers and the entries of every
    /// file, a later file's entry winning. `None` writes a full backup.
    pub parent: Option<ChainInput>,
    /// Walk every document's history links-first instead of by key, as a
    /// history whose links break the key order already does: a test drives the
    /// shape a node's own writes never make, to check the incremental's filter
    /// on it (`defra.backup.car.incremental.contents`).
    #[cfg(any(test, feature = "testing"))]
    pub force_unordered: bool,
}

/// [`export_backup_as`] in [`RequestContext::ambient`].
pub async fn export_backup(
    database: &Arc<DB>,
    options: ExportOptions,
) -> crate::Result<BackupStream> {
    export_backup_as(&RequestContext::ambient(), database, options).await
}

/// Starts the export `options` asks for, as the identity acting in
/// `context`: with node access control it needs the `backup-export`
/// permission, and without it only a node in development mode exports. The
/// stream is handed back once the export is allowed and its documents are
/// whole, so any refusal comes here, before the file's first byte.
pub async fn export_backup_as(
    context: &RequestContext,
    database: &Arc<DB>,
    options: ExportOptions,
) -> crate::Result<BackupStream> {
    let (mut stream, output) = stream::channel();
    let task_database = Arc::clone(database);
    let context = context.clone();
    crate::database::spawn::spawn_task(database.pool(), "db::backup_export", async move {
        run::run(&context, &task_database, &options, output).await;
    });
    stream.ready().await?;
    Ok(stream)
}
