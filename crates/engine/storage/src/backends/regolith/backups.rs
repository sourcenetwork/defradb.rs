//! Store backups (`defra.backup.store`): the whole store copied into a backup
//! directory through regolith's [`BackupEngine`], listed and purged there, and
//! restored offline into an empty store directory.
//!
//! The work is blocking file I/O, so a create, a list and a purge each run on
//! one of the pool's blocking threads, never on a database worker. A create
//! and a purge on one node take turns ([`StoreBackups::turn`]): the engine's
//! contract is one writer per backup directory, since a purge removes every
//! shared file no finished backup lists, a file a create has copied and not
//! yet listed included. Another process is kept out by the directory's lock
//! file, the one a regolith database directory takes; a restore holds it too,
//! so no purge deletes a file the restore is reading. A restore writes the
//! store in place, into a target that must not exist or be empty, holding the
//! target's lock and marking it as being restored ([`RESTORING`]) until the
//! store is whole: a node refuses to open a marked directory, so it never sees
//! a store half restored, even when the restore is cut short, and the next
//! restore clears what one cut short left. The restore looks at the target
//! before it takes the lock, so a refusal writes nothing, and again once it
//! holds it, so a store a node made in between is never written over.
//! `proofs/tla/StoreBackup.tla` models both.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use regolith::env::FileLock;
use regolith::sync::{OwnedSemaphorePermit, Semaphore};
use regolith::{BackupEngine, BackupId, BackupInfo, Db, Env, KeyProvider, UnreadableBackup};
use serde::{Deserialize, Serialize};

use super::{RegolithStore, RegolithStoreOptions};
use crate::corekv::{Error, Result, SharedFailure};

/// The lock file a regolith directory holds while it is open.
const LOCK: &str = "LOCK";

/// The file a restore marks the store directory with while it writes, first
/// and durably, and removes last once the store is whole: a node refuses to
/// open a directory that holds it, and a later restore clears the directory.
pub const RESTORING: &str = "RESTORING";

/// A store backup, as its backup directory describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreBackup {
    /// The backup's id: one past the largest its directory held.
    pub id: u64,
    /// When it was created, in Unix seconds.
    pub created_at: u64,
    /// How many table files it holds.
    pub files: u64,
    /// The bytes of those files.
    pub bytes: u64,
}

impl From<BackupInfo> for StoreBackup {
    fn from(info: BackupInfo) -> Self {
        Self {
            id: info.id.0,
            created_at: info.created_at_unix,
            files: info.file_count as u64,
            bytes: info.bytes,
        }
    }
}

/// A backup of a listing, or the one a create made: described, or its id and
/// why its description cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ListedStoreBackup {
    /// A backup whose description reads.
    Readable(StoreBackup),
    /// A backup whose description does not.
    Unreadable {
        /// The backup's id.
        id: u64,
        /// Why it cannot be read.
        error: String,
    },
}

/// Why a store backup operation was refused or failed. The texts are the
/// ones `defra.backup.store` gives every client.
#[derive(Debug, thiserror::Error)]
pub enum StoreBackupError {
    /// The node keeps its store in memory.
    #[error("store backups need a store on disk, and this node keeps its store in memory")]
    InMemory,
    /// The node was built without a backup directory.
    #[error("store backups need a backup directory, and this node was started without one")]
    NoDirectory,
    /// The backup directory is the store directory or inside it.
    #[error(
        "backup directory {} is inside the store directory {}: choose a directory outside it",
        .dir.display(),
        .store.display()
    )]
    InsideStore { dir: PathBuf, store: PathBuf },
    /// A restore's store directory is its backup directory or inside it.
    #[error(
        "store directory {} is inside the backup directory {}: restore into a directory outside it",
        .store.display(),
        .dir.display()
    )]
    StoreInsideBackups { store: PathBuf, dir: PathBuf },
    /// Another process holds the backup directory's lock.
    #[error("backup directory {} is in use by another process", .0.display())]
    DirectoryInUse(PathBuf),
    /// A node holds the target store directory.
    #[error(
        "store directory {} is in use by a running node: stop the node before restoring into it",
        .0.display()
    )]
    StoreInUse(PathBuf),
    /// The target store directory already holds a store.
    #[error(
        "store directory {} already holds a store: restore into an empty directory",
        .0.display()
    )]
    HoldsStore(PathBuf),
    /// The target store directory holds something other than a store.
    #[error(
        "store directory {} is not empty: restore into an empty directory",
        .0.display()
    )]
    NotEmpty(PathBuf),
    /// Another restore is writing the target store directory.
    #[error("store directory {} is being restored by another process", .0.display())]
    RestoreUnderWay(PathBuf),
    /// A restore into the store directory was cut short: the store there is
    /// not whole, so it does not open.
    #[error(
        "a store restore into {} was cut short: run defradb storage restore again",
        .0.display()
    )]
    CutShort(PathBuf),
    /// The backup directory holds no readable backup.
    #[error("backup directory {} holds no store backup to restore", .0.display())]
    NoBackup(PathBuf),
    /// The backup directory holds no backup with this id.
    #[error("backup directory {} holds no store backup {}", .0.display(), .1)]
    UnknownBackup(PathBuf, u64),
    /// The backup is sealed and the restore was given no key.
    #[error(
        "store backup {0} is encrypted at rest: restore it with the node's at-rest encryption key"
    )]
    NeedsKey(u64),
    /// The engine failed the operation.
    #[error("{action}: {source}")]
    Engine {
        action: String,
        #[source]
        source: regolith::Error,
    },
    /// The work could not be run off the database's workers.
    #[error("store backup could not run off the database's workers: {0}")]
    Worker(#[from] workers::Error),
}

impl StoreBackupError {
    /// Whether the store or the backup directory ran out of space.
    pub fn is_storage_full(&self) -> bool {
        match self {
            Self::Engine {
                source:
                    regolith::Error::Io(cause)
                    | regolith::Error::BackgroundFailed { source: cause, .. }
                    | regolith::Error::WalLatched { source: cause, .. },
                ..
            } => cause.kind() == ErrorKind::StorageFull,
            _ => false,
        }
    }
}

/// What a node's store backups go through: its store and backup directory,
/// and the turn its creates and purges take.
pub struct StoreBackups {
    place: Place,
    turn: Arc<Semaphore>,
    hold: Hold,
}

/// Where the node's store and backups are.
enum Place {
    /// The store is kept in memory: nothing to back up.
    Memory,
    /// The store is on disk; its backups go into `dir`, when it has one.
    Disk {
        store: RegolithStore,
        dir: Option<PathBuf>,
    },
}

/// This node's turn to change its backup directory ([`StoreBackups::turn`]):
/// one create or purge at a time. Held until the work it is given to ends on
/// its blocking thread, even when the caller stops waiting for it.
pub struct StoreBackupTurn {
    /// Held, never read: the node's one permit, given back when dropped.
    _permit: OwnedSemaphorePermit,
}

impl StoreBackups {
    /// Backups of `store`, which is on disk, into `dir`; without a directory
    /// every operation refuses ([`StoreBackupError::NoDirectory`]). Refuses a
    /// directory that is the store's or inside it
    /// ([`StoreBackupError::InsideStore`]): a backup there would copy itself.
    pub fn on_disk(store: &RegolithStore, dir: Option<PathBuf>) -> Result<Self> {
        if let Some(dir) = &dir {
            if resolved(dir).starts_with(resolved(store.path())) {
                return Err(StoreBackupError::InsideStore {
                    dir: dir.clone(),
                    store: store.path().to_path_buf(),
                }
                .into());
            }
        }
        Ok(Self::at(Place::Disk {
            store: store.clone(),
            dir,
        }))
    }

    /// The backups of a store kept in memory: every operation refuses
    /// ([`StoreBackupError::InMemory`]).
    pub fn in_memory() -> Self {
        Self::at(Place::Memory)
    }

    fn at(place: Place) -> Self {
        Self {
            place,
            turn: Arc::new(Semaphore::new(1)),
            hold: Hold::default(),
        }
    }

    /// The backup directory, once the node has one.
    pub fn dir(&self) -> Option<&Path> {
        match &self.place {
            Place::Disk { dir, .. } => dir.as_deref(),
            Place::Memory => None,
        }
    }

    /// Backs the store up into the backup directory, which it creates when
    /// it does not exist, and describes the backup, or names it when its
    /// description cannot be read, in the `turn` this node's [`Self::turn`]
    /// gave. Every write acknowledged before the call is in it.
    ///
    /// A close does not wait for a backup that has not captured the store
    /// yet, which then fails. Once captured, the copy holds the store's
    /// compactions off, so a close that has to stop a compaction waiting
    /// behind it waits for the copy to end; the copy keeps the engine alive
    /// until then.
    pub async fn create(&self, turn: StoreBackupTurn) -> Result<ListedStoreBackup> {
        let (store, dir) = self.place()?;
        store.ensure_open()?;
        let (db, env, hold) = (store.engine_handle(), store.files_env(), self.hold.clone());
        store
            .off_workers(move || {
                let _turn = turn;
                let _lock = hold_directory(&*env, &dir)?;
                hold.here();
                create_in(db.db(), env, &dir)
            })
            .await
    }

    /// Every backup in the backup directory, oldest first; none when the
    /// directory does not exist. Does not wait for a create or a purge.
    pub async fn list(&self) -> Result<Vec<ListedStoreBackup>> {
        let (store, dir) = self.place()?;
        let env = store.files_env();
        store
            .off_workers(move || match env.exists(&dir) {
                true => list_in(&open_engine(env, &dir)?),
                false => Ok(Vec::new()),
            })
            .await
    }

    /// Deletes every backup but the `keep` newest, and every file no backup
    /// left holds, in the `turn` this node's [`Self::turn`] gave.
    pub async fn purge(&self, turn: StoreBackupTurn, keep: usize) -> Result<()> {
        let (store, dir) = self.place()?;
        let (env, hold) = (store.files_env(), self.hold.clone());
        store
            .off_workers(move || {
                let _turn = turn;
                if !env.exists(&dir) {
                    return Ok(());
                }
                let _lock = hold_directory(&*env, &dir)?;
                hold.here();
                open_engine(env, &dir)?
                    .purge_old_backups(keep)
                    .map_err(|source| failed("failed to purge store backups", source))
            })
            .await
    }

    fn place(&self) -> Result<(&RegolithStore, PathBuf)> {
        match &self.place {
            Place::Memory => Err(StoreBackupError::InMemory.into()),
            Place::Disk { dir: None, .. } => Err(StoreBackupError::NoDirectory.into()),
            Place::Disk {
                store,
                dir: Some(dir),
            } => Ok((store, dir.clone())),
        }
    }

    /// This node's turn to change its backup directory, for one create or
    /// purge: waits for a create or a purge under way on this node to end
    /// first. Refuses a node that has no store backups as a create or a
    /// purge would.
    pub async fn turn(&self) -> Result<StoreBackupTurn> {
        self.place()?;
        Ok(StoreBackupTurn {
            _permit: self.turn.acquire_owned(1).await,
        })
    }
}

/// Restores backup `id` (the newest readable one when `None`) from the backup
/// directory `from` into the store directory `into`, which must not exist or
/// be empty and have no node running on it, sealing the restored store with
/// the at-rest keys `options` carries. Blocking: run it with no node running,
/// off any database worker. Returns the id restored.
///
/// Holds `from` as a create or a purge does, and `into` as an open store
/// does, for the whole restore, and marks `into` as being restored until the
/// store is whole. A refusal before it holds `into` writes nothing; one once
/// it holds it, and a failure, leave `into` as the restore found it but for
/// the lock file, which stays because a node may hold it; a restore cut short leaves
/// `into` marked, so no node opens it, and the next restore clears it.
pub fn restore(
    from: &Path,
    id: Option<u64>,
    into: &Path,
    options: &RegolithStoreOptions,
) -> Result<u64> {
    restore_holding(from, id, into, options, &Hold::default())
}

/// [`restore`], stopping at `hold` once it holds every directory and before
/// it writes the store.
fn restore_holding(
    from: &Path,
    id: Option<u64>,
    into: &Path,
    options: &RegolithStoreOptions,
    hold: &Hold,
) -> Result<u64> {
    apart(from, into)?;
    let env = regolith::env::std_env();
    // Opening the engine creates its directories: a directory without them
    // holds no backup, and is left as it is.
    if !env.is_dir(&from.join("meta")) {
        return Err(missing(from, id).into());
    }
    let _from = hold_directory(&*env, from)?;
    let engine = open_engine(Arc::clone(&env), from)?;
    let id = chosen(&list_in(&engine)?, from, id)?;
    let looked = vacant(&*env, into)?;
    let made = !env.exists(into);
    hold.looked();
    let _into = take_store_directory(&*env, into, looked)?;
    // A node may have made a store there and stopped, or another restore
    // finished or been cut short there, between the look and the lock: what
    // `into` holds now, under the lock, is what the restore goes by.
    let resumed = vacancy(&*env, into)?;
    let restored = mark(&*env, into, resumed, made).and_then(|()| {
        hold.here();
        let keys = options
            .at_rest_keys_arc()
            .map(|keys| keys as Arc<dyn KeyProvider>);
        engine
            .restore(BackupId(id), into, keys)
            .map_err(|source| match source {
                regolith::Error::KeyProviderRequired => StoreBackupError::NeedsKey(id).into(),
                source => engine_error(format!("failed to restore store backup {id}"), source),
            })
    });
    if let Err(failed) = restored {
        // What the restore wrote goes with it, then the mark, unless the
        // restore found the directory marked; the failure is the restore's.
        // One part way leaves the mark, so no node opens the directory until
        // the next restore clears it.
        if let Err(error) = undo(&*env, into, resumed) {
            tracing::warn!(
                %error,
                dir = %into.display(),
                "a failed store restore could not remove what it wrote; the store directory stays marked until a restore into it runs again"
            );
        }
        return Err(failed);
    }
    // The store is whole: a failure to remove the mark leaves it whole, and
    // marked at worst, which the next restore clears.
    unmark(&*env, into)?;
    Ok(id)
}

/// Refuses a restore whose backup directory `from` and store directory
/// `into` overlap, before either is touched: clearing a store directory a
/// restore cut short removes everything in it but its mark and lock file,
/// a backup directory inside it included, and a store written inside the
/// backup directory lands among the backup engine's own files.
fn apart(from: &Path, into: &Path) -> Result<()> {
    let (backups, store) = (resolved(from), resolved(into));
    if backups.starts_with(&store) {
        return Err(StoreBackupError::InsideStore {
            dir: from.to_path_buf(),
            store: into.to_path_buf(),
        }
        .into());
    }
    if store.starts_with(&backups) {
        return Err(StoreBackupError::StoreInsideBackups {
            store: into.to_path_buf(),
            dir: from.to_path_buf(),
        }
        .into());
    }
    Ok(())
}

/// The id a restore asked for, if `listed` holds it, or the newest readable
/// backup.
fn chosen(listed: &[ListedStoreBackup], from: &Path, id: Option<u64>) -> Result<u64> {
    let found = match id {
        Some(id) => listed.iter().any(|backup| backup.id() == id).then_some(id),
        None => listed.iter().rev().find_map(|backup| match backup {
            ListedStoreBackup::Readable(backup) => Some(backup.id),
            ListedStoreBackup::Unreadable { .. } => None,
        }),
    };
    found.ok_or_else(|| missing(from, id).into())
}

fn missing(from: &Path, id: Option<u64>) -> StoreBackupError {
    match id {
        Some(id) => StoreBackupError::UnknownBackup(from.to_path_buf(), id),
        None => StoreBackupError::NoBackup(from.to_path_buf()),
    }
}

/// Refuses a store directory a restore cannot write: one a node or another
/// restore holds, one that holds a store, one that holds anything else. Only
/// reads: a directory that does not exist is not made. Whether it holds a
/// restore cut short, which the restore clears.
fn vacant(env: &dyn Env, into: &Path) -> Result<bool> {
    if !env.exists(into) {
        return Ok(false);
    }
    if env.exists(&into.join(LOCK)) {
        // A shared lock opens the lock file as it is, writing nothing, and
        // meets the exclusive one a running node or restore holds.
        drop(probe(env, into, env.exists(&into.join(RESTORING)))?);
    }
    vacancy(env, into)
}

/// Whether the store directory `into`, which exists, holds a restore cut
/// short; refuses one that holds a store or anything else.
fn vacancy(env: &dyn Env, into: &Path) -> Result<bool> {
    if env.exists(&into.join(RESTORING)) {
        return Ok(true);
    }
    if env.exists(&into.join("MANIFEST")) {
        return Err(StoreBackupError::HoldsStore(into.to_path_buf()).into());
    }
    if holds_besides(env, into, &[LOCK])? {
        return Err(StoreBackupError::NotEmpty(into.to_path_buf()).into());
    }
    Ok(false)
}

/// A shared lock on the store directory `into`, refused while a node or a
/// restore (`marked`) holds it.
fn probe(env: &dyn Env, into: &Path, marked: bool) -> Result<Box<dyn FileLock>> {
    env.lock_file(into, false)
        .map_err(|error| held(into, marked, error))
}

/// The store directory's lock, the one an open store takes, creating the
/// directory: held for the whole restore so no node opens it meanwhile.
fn take_store_directory(env: &dyn Env, into: &Path, marked: bool) -> Result<Box<dyn FileLock>> {
    env.lock_file(into, true)
        .map_err(|error| held(into, marked, error))
}

/// Why the store directory's lock was refused: a restore holds a marked
/// directory, a node any other.
fn held(into: &Path, marked: bool, error: std::io::Error) -> Error {
    match (error.kind() == ErrorKind::AlreadyExists, marked) {
        (true, true) => StoreBackupError::RestoreUnderWay(into.to_path_buf()).into(),
        (true, false) => StoreBackupError::StoreInUse(into.to_path_buf()).into(),
        (false, _) => io(format!("failed to lock {}", into.display()), error),
    }
}

/// Marks `into` as being restored, durably, before anything of the store is
/// written; a directory a restore cut short is cleared under its mark.
fn mark(env: &dyn Env, into: &Path, resumed: bool, made: bool) -> Result<()> {
    let marking = || {
        if resumed {
            return clear(env, into);
        }
        env.write(&into.join(RESTORING), b"")?;
        env.sync_dir(into)?;
        match (made, into.parent()) {
            (true, Some(parent)) if !parent.as_os_str().is_empty() => env.sync_dir(parent),
            _ => Ok(()),
        }
    };
    marking().map_err(|error| io(format!("failed to mark {}", into.display()), error))
}

/// Removes the mark once the store is whole.
fn unmark(env: &dyn Env, into: &Path) -> Result<()> {
    env.remove_file(&into.join(RESTORING))
        .and_then(|()| env.sync_dir(into))
        .map_err(|error| {
            io(
                format!("failed to finish restoring {}", into.display()),
                error,
            )
        })
}

/// Removes what a failed restore wrote into `into`: everything under the
/// mark, then the mark, unless the restore found `into` marked (`resumed`)
/// and so leaves it as it found it, marked. A failure part way leaves the
/// mark. The lock file stays, and with it the directory: a node may have
/// opened the lock file to take its lock once the restore lets go, and a lock
/// file removed under it would let that node and one that makes a new one
/// both hold the directory.
fn undo(env: &dyn Env, into: &Path, resumed: bool) -> std::io::Result<()> {
    clear(env, into)?;
    if resumed {
        return Ok(());
    }
    // A mark the restore failed to write is not there to remove.
    match env.remove_file(&into.join(RESTORING)) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => env.sync_dir(into),
    }
}

/// Removes everything in `into` but the mark and the lock file, durably.
fn clear(env: &dyn Env, into: &Path) -> std::io::Result<()> {
    for entry in env.read_dir(into)? {
        let entry = entry?;
        let kept = entry
            .path
            .file_name()
            .is_some_and(|name| name == RESTORING || name == LOCK);
        match (kept, entry.is_dir) {
            (true, _) => {}
            (false, true) => std::fs::remove_dir_all(&entry.path)?,
            (false, false) => env.remove_file(&entry.path)?,
        }
    }
    env.sync_dir(into)
}

/// Refuses to open the store at `path` while it is marked as being restored:
/// a restore holds it, or one was cut short there and the store is not whole.
pub(super) fn refuse_restoring(env: &dyn Env, path: &Path) -> Result<()> {
    if !env.exists(&path.join(RESTORING)) {
        return Ok(());
    }
    if env.exists(&path.join(LOCK)) {
        drop(probe(env, path, true)?);
    }
    Err(StoreBackupError::CutShort(path.to_path_buf()).into())
}

/// What an open of the store at `path` that failed with `error` reports: a
/// restore's refusal when the directory is marked as being restored, as a
/// restore that took it after the open looked for the mark leaves it; else
/// `error`.
pub(super) fn refused_open(env: &dyn Env, path: &Path, error: Error) -> Error {
    refuse_restoring(env, path).err().unwrap_or(error)
}

/// Refuses the store at `path` an open holding its lock found marked: no
/// restore holds it, so one was cut short there.
pub(super) fn refuse_cut_short(env: &dyn Env, path: &Path) -> Result<()> {
    match env.exists(&path.join(RESTORING)) {
        true => Err(StoreBackupError::CutShort(path.to_path_buf()).into()),
        false => Ok(()),
    }
}

/// Whether `dir` holds an entry other than those `ignoring` names.
fn holds_besides(env: &dyn Env, dir: &Path, ignoring: &[&str]) -> Result<bool> {
    let read = |error| io(format!("failed to read {}", dir.display()), error);
    for entry in env.read_dir(dir).map_err(read)? {
        let entry = entry.map_err(read)?;
        let ignored = entry
            .path
            .file_name()
            .is_some_and(|name| ignoring.iter().any(|ignored| name == *ignored));
        if !ignored {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `path` made absolute, each prefix that exists resolved (links and `..`)
/// and the rest read as written, so two names of one directory compare
/// equal whether or not it exists yet.
fn resolved(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut real = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                real.pop();
            }
            component => {
                real.push(component);
                if let Ok(canonical) = real.canonicalize() {
                    real = canonical;
                }
            }
        }
    }
    real
}

impl From<StoreBackupError> for Error {
    fn from(error: StoreBackupError) -> Self {
        let text = error.to_string();
        Error::StoreBackup(Arc::new(SharedFailure::new(error, text)))
    }
}

impl ListedStoreBackup {
    /// The backup's id, readable or not.
    pub fn id(&self) -> u64 {
        match self {
            Self::Readable(backup) => backup.id,
            Self::Unreadable { id, .. } => *id,
        }
    }
}

/// Takes the backup directory's lock, creating the directory, so no other
/// process creates, purges or restores in it at the same time.
fn hold_directory(env: &dyn Env, dir: &Path) -> Result<Box<dyn FileLock>> {
    env.lock_file(dir, true)
        .map_err(|error| match error.kind() == ErrorKind::AlreadyExists {
            true => StoreBackupError::DirectoryInUse(dir.to_path_buf()).into(),
            false => io(format!("failed to lock {}", dir.display()), error),
        })
}

fn open_engine(env: Arc<dyn Env>, dir: &Path) -> Result<BackupEngine> {
    BackupEngine::open_with_env(dir, env).map_err(|source| {
        engine_error(
            format!("failed to open backup directory {}", dir.display()),
            source,
        )
    })
}

/// A new backup of `db` in `dir`: described, or named when its description
/// cannot be read, since the backup is there all the same.
fn create_in(db: &Db, env: Arc<dyn Env>, dir: &Path) -> Result<ListedStoreBackup> {
    let mut engine = open_engine(env, dir)?;
    let id = engine
        .create_backup(db)
        .map_err(|source| failed("failed to create a store backup", source))?;
    Ok(described(&engine, id))
}

/// Backup `id` as `engine` describes it. The engine describes no single
/// backup, so this reads the listing up to `id`: the description of every
/// backup before it too.
fn described(engine: &BackupEngine, id: BackupId) -> ListedStoreBackup {
    let unreadable = |error: String| ListedStoreBackup::Unreadable { id: id.0, error };
    engine
        .list_backups()
        .find_map(|entry| match entry {
            Ok(Ok(info)) if info.id == id => Some(ListedStoreBackup::Readable(info.into())),
            Ok(Err(cause)) if cause.id == id => Some(unreadable(cause.to_string())),
            Ok(_) => None,
            Err(walk) => Some(unreadable(walk.to_string())),
        })
        .unwrap_or_else(|| unreadable(format!("backup {id} is not listed")))
}

fn list_in(engine: &BackupEngine) -> Result<Vec<ListedStoreBackup>> {
    let mut listed = Vec::new();
    for entry in engine.list_backups() {
        let entry = entry.map_err(|source| failed("failed to list store backups", source))?;
        listed.extend(listed_entry(entry));
    }
    Ok(listed)
}

/// One backup of a listing; none for one whose description was deleted
/// while the listing read it, by a purge under way.
fn listed_entry(
    entry: std::result::Result<BackupInfo, UnreadableBackup>,
) -> Option<ListedStoreBackup> {
    match entry {
        Ok(info) => Some(ListedStoreBackup::Readable(info.into())),
        Err(UnreadableBackup {
            reason: regolith::Error::Io(cause),
            ..
        }) if cause.kind() == ErrorKind::NotFound => None,
        Err(cause) => Some(ListedStoreBackup::Unreadable {
            id: cause.id.0,
            error: cause.to_string(),
        }),
    }
}

fn failed(action: &str, source: regolith::Error) -> Error {
    engine_error(action.to_owned(), source)
}

fn engine_error(action: String, source: regolith::Error) -> Error {
    StoreBackupError::Engine { action, source }.into()
}

fn io(action: String, error: std::io::Error) -> Error {
    engine_error(action, regolith::Error::Io(error))
}

/// Where a test holds a create, a purge or a restore part way through, once
/// it holds its directories (`at`), or a restore once it has looked at the
/// store directory and before it takes its lock (`looked`); nowhere outside
/// tests.
#[derive(Clone, Default)]
struct Hold {
    #[cfg(test)]
    at: Option<Arc<HoldPoint>>,
    #[cfg(test)]
    looked: Option<Arc<HoldPoint>>,
}

/// A test's hold: set `reached` on arrival, then wait for `release`.
#[cfg(test)]
struct HoldPoint {
    reached: regolith::sync::Event,
    release: regolith::sync::Event,
}

#[cfg(test)]
impl HoldPoint {
    fn stop(&self) {
        self.reached.set();
        let _ = workers::block_on(self.release.wait());
    }
}

impl Hold {
    fn here(&self) {
        #[cfg(test)]
        if let Some(point) = &self.at {
            point.stop();
        }
    }

    fn looked(&self) {
        #[cfg(test)]
        if let Some(point) = &self.looked {
            point.stop();
        }
    }
}

/// The work a create, a list or a purge does on a blocking thread.
trait BlockingWork<T>: FnOnce() -> Result<T> + Send + 'static {}

impl<CallbackImplementation, T> BlockingWork<T> for CallbackImplementation where
    CallbackImplementation: FnOnce() -> Result<T> + Send + 'static
{
}

impl RegolithStore {
    /// Runs `work` on one of the pool's blocking threads: the store's pool,
    /// or the process's default one off any pool.
    async fn off_workers<F, T>(&self, work: F) -> Result<T>
    where
        F: BlockingWork<T>,
        T: Send + 'static,
    {
        let pool = match self.pool() {
            Some(pool) => pool.clone(),
            None => workers::default_pool().map_err(StoreBackupError::from)?,
        };
        pool.spawn_blocking(work)
            .await
            .map_err(StoreBackupError::from)?
            .await
            .map_err(StoreBackupError::from)?
    }
}

#[cfg(test)]
#[path = "backups_tests.rs"]
mod tests;
