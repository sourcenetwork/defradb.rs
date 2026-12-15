//! Block backup export (`defra.backup.car.export`): the covered documents
//! with their whole history, their collections' definitions and the state a
//! node needs to rebuild them, as a zstd-framed CAR the caller streams.
//!
//! The export runs as a task on the database's pool, reading one snapshot,
//! and hands the file over a page at a time as its caller asks for it
//! ([`BackupStream`]). Every refusal comes before the first byte.

mod blocks;
mod dag;
mod docs;
mod document;
mod pages;
mod run;
mod scope;
mod state;
mod stream;
mod unordered;

use std::sync::Arc;

use defra_core::RequestContext;
use storage::corekv::Store;

pub use stream::BackupStream;

use crate::DB;

/// What an export covers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportOptions {
    /// The collections to export, each with its chunk collections; every
    /// collection when empty.
    pub collections: Vec<String>,
    /// Write the encryption blocks of encrypted documents, plaintext keys
    /// included. Without it, an export that reaches one is refused.
    pub include_keys: bool,
}

/// [`export_backup_as`] in [`RequestContext::ambient`].
pub async fn export_backup<S>(
    database: &Arc<DB<S>>,
    options: ExportOptions,
) -> crate::Result<BackupStream>
where
    S: Store + 'static,
{
    export_backup_as(&RequestContext::ambient(), database, options).await
}

/// Starts the export `options` asks for, as the identity acting in
/// `context`: with node access control it needs the `backup-export`
/// permission, and without it only a node in development mode exports. The
/// stream is handed back once the export is allowed and its documents are
/// whole, so any refusal comes here, before the file's first byte.
pub async fn export_backup_as<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    options: ExportOptions,
) -> crate::Result<BackupStream>
where
    S: Store + 'static,
{
    let (mut stream, output) = stream::channel();
    let task_database = Arc::clone(database);
    let context = context.clone();
    crate::database::spawn::spawn_task(database.pool(), "db::backup_export", async move {
        run::run(&context, &task_database, &options, output).await;
    });
    stream.ready().await?;
    Ok(stream)
}
