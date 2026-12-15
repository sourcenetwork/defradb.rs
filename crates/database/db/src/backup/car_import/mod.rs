//! Block backup import (`defra.backup.car.import`): a backup file restored
//! through the merge handler, in file order, as its caller sends it.
//!
//! The import runs as a task on the database's pool and reads the file a
//! chunk at a time as its caller pushes it ([`BackupUpload`]), so it holds
//! a bounded part of it at a time (see `restore`'s bounds). It decides
//! access before it reads a byte, checks every block against its CID and
//! signature as it arrives, and merges each document once its blocks are
//! stored: the merges are its own, in file order, never the deferred re-drive
//! or the peer-to-peer coordinator's. Run again, it skips what is merged
//! (`proofs/tla/BackupRestoreResume.tla`).

mod record;
mod restore;
mod run;
mod state;
mod upload;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use run::allowed_in;

use std::sync::Arc;

use defra_core::RequestContext;
use storage::corekv::Store;

#[cfg(any(test, feature = "testing"))]
pub use upload::GatherCallback;
pub use upload::{BackupUpload, CHUNKS as UPLOAD_FRAMES};

use crate::DB;

/// [`import_backup_as`] in [`RequestContext::ambient`].
pub async fn import_backup<S>(database: &Arc<DB<S>>) -> crate::Result<BackupUpload>
where
    S: Store + 'static,
{
    import_backup_as(&RequestContext::ambient(), database).await
}

/// Starts an import as the identity acting in `context`: with node access
/// control it needs the `backup-import` permission, and without it only a
/// node in development mode imports. The upload is handed back once the
/// import is allowed, so a refusal comes here, before the file's first byte
/// is read; the caller then pushes the file and finishes it.
pub async fn import_backup_as<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
) -> crate::Result<BackupUpload>
where
    S: Store + 'static,
{
    let (pending, run) = prepare_import(context, database);
    run.detach();
    pending.ready().await
}

/// An import as [`import_backup_as`] starts it, not yet running: the caller
/// runs the [`ImportRun`] where it tracks its work (an embedded node, in its
/// request scope, so shutdown refuses a new import and drains a running
/// one), then waits for the [`PendingImport`].
pub fn prepare_import<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
) -> (PendingImport, ImportRun)
where
    S: Store + 'static,
{
    let (upload, input) = upload::channel();
    let task_database = Arc::clone(database);
    let context = context.clone();
    let work = async move {
        run::run(&context, &task_database, input).await;
    };
    let run = ImportRun {
        pool: database.pool().cloned(),
        work: Box::pin(work),
    };
    (PendingImport(upload), run)
}

/// An import's upload before the import has said it may go on.
#[derive(Debug)]
pub struct PendingImport(BackupUpload);

impl PendingImport {
    /// The upload, once the import is allowed: every refusal arrives here,
    /// before any byte of the file is sent.
    pub async fn ready(self) -> crate::Result<BackupUpload> {
        let mut upload = self.0;
        upload.ready().await?;
        Ok(upload)
    }
}

/// A prepared import's work. Awaited, it runs the import on the database's
/// pool and ends when the import ends, however it ends.
pub struct ImportRun {
    pool: Option<workers::Pool>,
    work: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
}

impl ImportRun {
    /// Runs the import on the database's pool with nobody awaiting it.
    pub fn detach(self) {
        crate::database::spawn::spawn_task(self.pool.as_ref(), TASK, self.work);
    }

    /// Runs the import on the database's pool, ending once it ends.
    pub async fn run(self) {
        let ended = crate::database::spawn::spawn_reported(self.pool.as_ref(), TASK, self.work);
        let _ = ended.await;
    }
}

/// The name of the import's task on the pool.
const TASK: &str = "db::backup_import";
