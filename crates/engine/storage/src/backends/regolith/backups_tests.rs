use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use futures::FutureExt;

use super::*;
use crate::corekv::{Reader, Store, Writer};

const KEY: [u8; 32] = [0x5a; 32];

/// How long a backup test may take, every wait for another task included, so
/// a regression fails with the stage it stopped at instead of hanging the
/// suite.
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

/// A test body, run on its own thread with the stages it reports to.
trait StageBody: FnOnce(Arc<Stages>) + Send + 'static {}

impl<F> StageBody for F where F: FnOnce(Arc<Stages>) + Send + 'static {}

/// The thread body regolith's `Env::spawn` hands over.
type SpawnBody = Box<dyn FnOnce() + Send + 'static>;

/// Where the backup and the writes beside it have got to.
#[derive(Debug, Default)]
struct Stages {
    backup_started: AtomicBool,
    backup_drain: AtomicBool,
    backup_capture: AtomicBool,
    backup_copy_done: AtomicBool,
    backup_copies: AtomicUsize,
    writes_committed: AtomicUsize,
}

impl Stages {
    fn describe(&self) -> String {
        format!(
            "backup started: {}, drain: {}, capture: {}, copy done: {}, tables copied: {}, writes committed: {}",
            self.backup_started.load(Ordering::Acquire),
            self.backup_drain.load(Ordering::Acquire),
            self.backup_capture.load(Ordering::Acquire),
            self.backup_copy_done.load(Ordering::Acquire),
            self.backup_copies.load(Ordering::Acquire),
            self.writes_committed.load(Ordering::Acquire),
        )
    }
}

/// Runs `body` on its own thread, and fails the test with the stage values
/// when it has not finished within [`DEADLINE`]. An outer future timeout
/// cannot interrupt a poll parked in synchronous I/O or a thread park, so the
/// test thread waits on a channel the worker signals when it returns.
fn within<F>(body: F)
where
    F: StageBody,
{
    let stages = Arc::new(Stages::default());
    let (finished, wait) = regolith::sync::unbounded();
    let worker_stages = Arc::clone(&stages);
    let worker = std::thread::Builder::new()
        .name("backup-copy-test".to_owned())
        .spawn(move || {
            body(worker_stages);
            let _ = finished.try_send(());
        })
        .unwrap();
    match workers::block_on_timeout(wait.recv_async(), DEADLINE) {
        Ok(_) => {
            if let Err(panic) = worker.join() {
                std::panic::resume_unwind(panic);
            }
        }
        Err(workers::Error::TimedOut) => panic!(
            "the test did not finish within {}s: {}",
            DEADLINE.as_secs(),
            stages.describe()
        ),
        Err(error) => panic!(
            "waiting for the test thread failed: {error}: {}",
            stages.describe()
        ),
    }
}

/// The standard environment, recording the backup stages its filesystem calls
/// pass through, so a hanging test can say where. Nothing is observed before
/// the backup starts: the test's writes touch no new log or table of their
/// own, so a flush opened while observing is the backup's drain, and the
/// manifest and backup directories belong to the backup alone.
#[derive(Debug)]
struct ProgressEnv {
    inner: Arc<dyn regolith::Env>,
    stages: Arc<Stages>,
    sst: PathBuf,
    wal: PathBuf,
    manifest: PathBuf,
    manifest_tmp: PathBuf,
    backup_meta: PathBuf,
    backup_shared: PathBuf,
}

impl ProgressEnv {
    fn new(stages: Arc<Stages>, data: &Path, backups: &Path) -> Self {
        Self {
            inner: regolith::env::std_env(),
            stages,
            sst: data.join("sst"),
            wal: data.join("wal"),
            manifest: data.join("MANIFEST"),
            manifest_tmp: data.join("MANIFEST.tmp"),
            backup_meta: backups.join("meta"),
            backup_shared: backups.join("shared"),
        }
    }

    fn observing(&self) -> bool {
        self.stages.backup_started.load(Ordering::Acquire)
    }
}

impl regolith::Env for ProgressEnv {
    fn create_dir_all(&self, path: &Path) -> std::io::Result<()> {
        self.inner.create_dir_all(path)
    }

    fn read_dir(&self, path: &Path) -> std::io::Result<regolith::env::ReadDir<'_>> {
        self.inner.read_dir(path)
    }

    fn open_read(&self, path: &Path) -> std::io::Result<Box<dyn regolith::env::ReadFile>> {
        self.inner.open_read(path)
    }

    fn open_write(
        &self,
        path: &Path,
        mode: regolith::env::WriteMode,
    ) -> std::io::Result<Box<dyn regolith::env::WriteFile>> {
        if self.observing() {
            if path.starts_with(&self.sst) {
                self.stages.backup_drain.store(true, Ordering::Release);
            }
            if path == self.manifest_tmp.as_path() {
                self.stages.backup_capture.store(true, Ordering::Release);
            }
        }
        self.inner.open_write(path, mode)
    }

    fn open_log(
        &self,
        path: &Path,
        mode: regolith::env::WriteMode,
    ) -> std::io::Result<Box<dyn regolith::env::LogFile>> {
        if self.observing() && path.starts_with(&self.wal) {
            self.stages.backup_drain.store(true, Ordering::Release);
        }
        self.inner.open_log(path, mode)
    }

    fn metadata(&self, path: &Path) -> std::io::Result<regolith::env::FileMeta> {
        self.inner.metadata(path)
    }

    fn remove_file(&self, path: &Path) -> std::io::Result<()> {
        self.inner.remove_file(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        if self.observing() {
            if from == self.manifest_tmp.as_path() && to == self.manifest.as_path() {
                self.stages.backup_capture.store(true, Ordering::Release);
            }
            if to.starts_with(&self.backup_meta)
                && to
                    .extension()
                    .is_some_and(|extension| extension == "backup")
            {
                self.stages.backup_copy_done.store(true, Ordering::Release);
            } else if to.starts_with(&self.backup_shared)
                && to.extension().is_some_and(|extension| extension == "sst")
            {
                self.stages.backup_copies.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.inner.rename(from, to)
    }

    fn hard_link(&self, src: &Path, dst: &Path) -> std::io::Result<()> {
        self.inner.hard_link(src, dst)
    }

    fn sync_dir(&self, path: &Path) -> std::io::Result<()> {
        self.inner.sync_dir(path)
    }

    fn lock_file(
        &self,
        path: &Path,
        exclusive: bool,
    ) -> std::io::Result<Box<dyn regolith::env::FileLock>> {
        self.inner.lock_file(path, exclusive)
    }

    fn capabilities(&self) -> regolith::env::Capabilities {
        self.inner.capabilities()
    }

    fn now_micros(&self) -> Option<u64> {
        self.inner.now_micros()
    }

    fn unix_secs(&self) -> Option<u64> {
        self.inner.unix_secs()
    }

    fn spawn(
        &self,
        name: &str,
        body: SpawnBody,
    ) -> std::io::Result<Box<dyn regolith::env::JoinHandle>> {
        self.inner.spawn(name, body)
    }

    fn disk_space(&self, path: &Path) -> std::io::Result<Option<regolith::env::DiskSpace>> {
        self.inner.disk_space(path)
    }

    fn drop_page_cache(&self, path: &Path) {
        self.inner.drop_page_cache(path)
    }
}

fn stage_env(stages: &Arc<Stages>, data: &Path, backups: &Path) -> RegolithStoreOptions {
    let mut options = RegolithStoreOptions::default();
    options.engine = options.engine.env(Arc::new(ProgressEnv::new(
        Arc::clone(stages),
        data,
        backups,
    )));
    options
}

fn run<F>(future: F) -> F::Output
where
    F: Future,
{
    workers::block_on(future).unwrap()
}

async fn write(store: &RegolithStore, key: &[u8], value: &[u8]) {
    let mut txn = store.new_txn(false).await.unwrap();
    txn.set(key, value).await.unwrap();
    txn.commit().await.unwrap();
}

/// Writes 256 bytes of `fill` under each key in `keys`, a hundred keys to a
/// commit.
async fn write_many(store: &RegolithStore, keys: std::ops::Range<u32>, fill: u8) {
    let keys: Vec<u32> = keys.collect();
    for chunk in keys.chunks(100) {
        let mut txn = store.new_txn(false).await.unwrap();
        for key in chunk {
            txn.set(&key.to_be_bytes(), &[fill; 256]).await.unwrap();
        }
        txn.commit().await.unwrap();
    }
}

async fn read(store: &RegolithStore, key: &[u8]) -> Option<Vec<u8>> {
    let txn = store.new_txn(true).await.unwrap();
    txn.get(key).await.unwrap().map(|value| value.to_vec())
}

fn refusal(error: Error) -> String {
    match error {
        Error::StoreBackup(failure) => failure.to_string(),
        other => panic!("not a store backup refusal: {other}"),
    }
}

fn ids(listed: &[ListedStoreBackup]) -> Vec<u64> {
    listed.iter().map(ListedStoreBackup::id).collect()
}

/// The description of a backup that reads.
fn readable(listed: ListedStoreBackup) -> StoreBackup {
    match listed {
        ListedStoreBackup::Readable(backup) => backup,
        unreadable => panic!("not described: {unreadable:?}"),
    }
}

/// Backups of `store` into `dir`.
fn backups_of(store: &RegolithStore, dir: &Path) -> StoreBackups {
    StoreBackups::on_disk(store, Some(dir.to_path_buf())).unwrap()
}

/// A backup of the store `backups` holds, in a turn of its own.
async fn create_backup(backups: &StoreBackups) -> Result<ListedStoreBackup> {
    backups.create(backups.turn().await?).await
}

/// A purge of `backups` keeping the `keep` newest, in a turn of its own.
async fn purge_backups(backups: &StoreBackups, keep: usize) -> Result<()> {
    backups.purge(backups.turn().await?, keep).await
}

fn hold_point() -> Arc<HoldPoint> {
    Arc::new(HoldPoint {
        reached: regolith::sync::Event::new(),
        release: regolith::sync::Event::new(),
    })
}

/// A hold a test releases, once the work holds its directories, and the
/// point it waits at.
fn held() -> (Hold, Arc<HoldPoint>) {
    let point = hold_point();
    let hold = Hold {
        at: Some(Arc::clone(&point)),
        looked: None,
    };
    (hold, point)
}

/// A hold a test releases, once a restore has looked at the store directory
/// and before it takes its lock, and the point it waits at.
fn held_after_look() -> (Hold, Arc<HoldPoint>) {
    let point = hold_point();
    let hold = Hold {
        at: None,
        looked: Some(Arc::clone(&point)),
    };
    (hold, point)
}

/// The names of the entries directly in `dir`, sorted.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Sets its event when dropped, panicking or not, so a test that fails while
/// one thread waits for another ends instead of waiting forever.
struct SetOnDrop<'a>(&'a regolith::sync::Event);

impl Drop for SetOnDrop<'_> {
    fn drop(&mut self) {
        self.0.set();
    }
}

fn wait(event: &regolith::sync::Event) {
    workers::block_on(event.wait()).unwrap();
}

/// Every entry under `path` and every file's bytes, or `None` when `path`
/// does not exist.
fn tree(path: &Path) -> Option<BTreeMap<PathBuf, Option<Vec<u8>>>> {
    if !path.exists() {
        return None;
    }
    let mut entries = BTreeMap::new();
    let mut dirs = vec![path.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap().path();
            if entry.is_dir() {
                entries.insert(entry.clone(), None);
                dirs.push(entry);
            } else {
                let bytes = std::fs::read(&entry).unwrap();
                entries.insert(entry, Some(bytes));
            }
        }
    }
    Some(entries)
}

/// Every acknowledged write is in a backup, a restore of it into a store
/// directory that does not exist opens with them, and a purge keeps only the
/// newest.
#[test]
fn a_backup_holds_every_acknowledged_write_and_restores_into_an_empty_directory() {
    run(async {
        let root = tempfile::tempdir().unwrap();
        let (data, dir) = (root.path().join("data"), root.path().join("backups"));
        let store = RegolithStore::open(&data).unwrap();
        let backups = backups_of(&store, &dir);
        assert!(backups.list().await.unwrap().is_empty());
        assert!(!dir.exists(), "a list creates no backup directory");

        write(&store, b"first", b"1").await;
        let first = readable(create_backup(&backups).await.unwrap());
        write(&store, b"second", b"2").await;
        let second = readable(create_backup(&backups).await.unwrap());
        assert_eq!((first.id, second.id), (1, 2));
        assert!(second.files >= 1 && second.bytes > 0);
        assert_eq!(
            backups.list().await.unwrap(),
            vec![
                ListedStoreBackup::Readable(first.clone()),
                ListedStoreBackup::Readable(second)
            ]
        );

        let into = root.path().join("restored");
        let options = RegolithStoreOptions::default();
        assert_eq!(restore(&dir, Some(1), &into, &options).unwrap(), 1);
        assert!(!into.join(RESTORING).exists());
        let restored = RegolithStore::open(&into).unwrap();
        assert_eq!(read(&restored, b"first").await.as_deref(), Some(&b"1"[..]));
        assert_eq!(read(&restored, b"second").await, None);

        let empty = root.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        assert_eq!(restore(&dir, None, &empty, &options).unwrap(), 2);
        let restored = RegolithStore::open(&empty).unwrap();
        assert_eq!(read(&restored, b"second").await.as_deref(), Some(&b"2"[..]));

        purge_backups(&backups, 1).await.unwrap();
        assert_eq!(ids(&backups.list().await.unwrap()), vec![2]);
        assert_eq!(
            refusal(restore(&dir, Some(1), &root.path().join("gone"), &options).unwrap_err()),
            format!("backup directory {} holds no store backup 1", dir.display())
        );
        purge_backups(&backups, 0).await.unwrap();
        assert_eq!(
            refusal(restore(&dir, None, &root.path().join("none"), &options).unwrap_err()),
            format!(
                "backup directory {} holds no store backup to restore",
                dir.display()
            )
        );
    });
}

/// Writes go on while a backup copies, and the backup ends, under a modest
/// write load.
#[test]
fn writes_go_on_while_a_backup_copies() {
    within(|stages| {
        run(async {
            let root = tempfile::tempdir().unwrap();
            let (data, dir) = (root.path().join("data"), root.path().join("backups"));
            let options = stage_env(&stages, &data, &dir);
            let store = RegolithStore::open_with_options(&data, options).unwrap();
            write(&store, b"before", b"0").await;
            stages.writes_committed.fetch_add(1, Ordering::Relaxed);
            let backups = backups_of(&store, &dir);
            let writes = async {
                for n in 0..200u32 {
                    write(&store, &n.to_be_bytes(), &[7; 512]).await;
                    stages.writes_committed.fetch_add(1, Ordering::Relaxed);
                }
            };
            let backup = async {
                stages.backup_started.store(true, Ordering::Release);
                create_backup(&backups).await
            };
            let (created, ()) = futures::join!(backup, writes);
            readable(created.unwrap());

            let into = root.path().join("restored");
            restore(&dir, None, &into, &RegolithStoreOptions::default()).unwrap();
            let restored = RegolithStore::open(&into).unwrap();
            assert_eq!(read(&restored, b"before").await.as_deref(), Some(&b"0"[..]));
            assert_eq!(
                read(&store, &199u32.to_be_bytes()).await.as_deref(),
                Some(&[7; 512][..])
            );
        });
    });
}

/// A transaction committed while a backup is created is in the backup whole
/// or not at all: each of its keys restores, or none does.
#[test]
fn a_backup_holds_each_transaction_written_meanwhile_whole_or_not_at_all() {
    const KEYS: u32 = 4;
    fn key(txn: u32, part: u32) -> Vec<u8> {
        format!("txn-{txn:04}-{part}").into_bytes()
    }
    within(|stages| {
        run(async {
            let root = tempfile::tempdir().unwrap();
            let (data, dir) = (root.path().join("data"), root.path().join("backups"));
            let options = stage_env(&stages, &data, &dir);
            let store = RegolithStore::open_with_options(&data, options).unwrap();
            let backups = backups_of(&store, &dir);
            let writes = async {
                for txn in 0..200u32 {
                    let mut writing = store.new_txn(false).await.unwrap();
                    for part in 0..KEYS {
                        writing.set(&key(txn, part), &[3; 256]).await.unwrap();
                    }
                    writing.commit().await.unwrap();
                    stages.writes_committed.fetch_add(1, Ordering::Relaxed);
                }
            };
            let backup = async {
                stages.backup_started.store(true, Ordering::Release);
                create_backup(&backups).await
            };
            let (created, ()) = futures::join!(backup, writes);
            readable(created.unwrap());

            let into = root.path().join("restored");
            restore(&dir, None, &into, &RegolithStoreOptions::default()).unwrap();
            let restored = RegolithStore::open(&into).unwrap();
            for txn in 0..200u32 {
                let mut held = 0;
                for part in 0..KEYS {
                    held += u32::from(read(&restored, &key(txn, part)).await.is_some());
                }
                assert!(
                    held == 0 || held == KEYS,
                    "transaction {txn}: {held} of {KEYS} keys"
                );
            }
        });
    });
}

/// A restore never writes into a directory a store has open, nor into one
/// that holds a store or anything else, and leaves it and the backup
/// directory as they were.
#[test]
fn a_restore_refuses_a_store_in_use_a_store_at_rest_and_a_directory_not_empty() {
    run(async {
        let root = tempfile::tempdir().unwrap();
        let (data, dir) = (root.path().join("data"), root.path().join("backups"));
        let store = RegolithStore::open(&data).unwrap();
        write(&store, b"key", b"kept").await;
        create_backup(&backups_of(&store, &dir)).await.unwrap();
        write(&store, b"key", b"newer").await;
        let options = RegolithStoreOptions::default();
        let backed_up = tree(&dir);

        assert_eq!(
            refusal(restore(&dir, None, &data, &options).unwrap_err()),
            format!(
                "store directory {} is in use by a running node: stop the node before restoring into it",
                data.display()
            )
        );
        assert_eq!(read(&store, b"key").await.as_deref(), Some(&b"newer"[..]));

        store.close().await.unwrap();
        drop(store);
        let stopped = tree(&data);
        assert_eq!(
            refusal(restore(&dir, None, &data, &options).unwrap_err()),
            format!(
                "store directory {} already holds a store: restore into an empty directory",
                data.display()
            )
        );
        assert_eq!(tree(&data), stopped);

        let notes = root.path().join("notes");
        std::fs::create_dir(&notes).unwrap();
        std::fs::write(notes.join("todo.txt"), b"mine").unwrap();
        let kept = tree(&notes);
        assert_eq!(
            refusal(restore(&dir, None, &notes, &options).unwrap_err()),
            format!(
                "store directory {} is not empty: restore into an empty directory",
                notes.display()
            )
        );
        assert_eq!(tree(&notes), kept);
        assert_eq!(tree(&dir), backed_up);

        let reopened = RegolithStore::open(&data).unwrap();
        assert_eq!(
            read(&reopened, b"key").await.as_deref(),
            Some(&b"newer"[..])
        );
    });
}

/// A restore that refuses for want of a backup writes nothing: a backup
/// directory without one is left as it was, and the store directory is not
/// made.
#[test]
fn a_restore_refused_for_want_of_a_backup_writes_nothing() {
    run(async {
        let root = tempfile::tempdir().unwrap();
        let into = root.path().join("restored");
        let options = RegolithStoreOptions::default();

        let absent = root.path().join("absent");
        assert_eq!(
            refusal(restore(&absent, None, &into, &options).unwrap_err()),
            format!(
                "backup directory {} holds no store backup to restore",
                absent.display()
            )
        );
        assert!(!absent.exists());

        let empty = root.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        assert_eq!(
            refusal(restore(&empty, Some(3), &into, &options).unwrap_err()),
            format!(
                "backup directory {} holds no store backup 3",
                empty.display()
            )
        );
        assert_eq!(tree(&empty), Some(BTreeMap::new()));

        let (data, dir) = (root.path().join("data"), root.path().join("backups"));
        let store = RegolithStore::open(&data).unwrap();
        write(&store, b"key", b"value").await;
        create_backup(&backups_of(&store, &dir)).await.unwrap();
        let backed_up = tree(&dir);
        assert_eq!(
            refusal(restore(&dir, Some(9), &into, &options).unwrap_err()),
            format!("backup directory {} holds no store backup 9", dir.display())
        );
        assert_eq!(tree(&dir), backed_up);
        assert!(!into.exists());
    });
}

/// Part way through, a restore holds the backup directory, so the node's
/// create and purge there are refused; it holds the store directory and has
/// marked it, so a store does not open there and a second restore is refused;
/// and once the store is whole the mark is gone.
#[test]
fn a_restore_part_way_holds_its_directories_and_marks_the_store_directory() {
    let root = tempfile::tempdir().unwrap();
    let (data, dir) = (root.path().join("data"), root.path().join("backups"));
    let store = RegolithStore::open(&data).unwrap();
    run(write(&store, b"key", b"value"));
    let backups = backups_of(&store, &dir);
    run(create_backup(&backups)).unwrap();
    let into = root.path().join("restored");
    let options = RegolithStoreOptions::default();
    let (hold, point) = held();

    std::thread::scope(|scope| {
        let restoring = scope.spawn(|| {
            let _arrived = SetOnDrop(&point.reached);
            restore_holding(&dir, None, &into, &options, &hold)
        });
        let _released = SetOnDrop(&point.release);
        wait(&point.reached);

        assert!(into.join(RESTORING).exists());
        let being_restored = format!(
            "store directory {} is being restored by another process",
            into.display()
        );
        assert_eq!(
            RegolithStore::open(&into).err().map(refusal),
            Some(being_restored)
        );
        let in_use = format!(
            "backup directory {} is in use by another process",
            dir.display()
        );
        assert_eq!(
            refusal(restore(&dir, None, &into, &options).unwrap_err()),
            in_use
        );
        assert_eq!(
            refusal(run(purge_backups(&backups, 0)).unwrap_err()),
            in_use
        );
        assert_eq!(refusal(run(create_backup(&backups)).unwrap_err()), in_use);

        point.release.set();
        assert_eq!(restoring.join().unwrap().unwrap(), 1);
    });
    assert!(!into.join(RESTORING).exists());
    let restored = RegolithStore::open(&into).unwrap();
    assert_eq!(run(read(&restored, b"key")).as_deref(), Some(&b"value"[..]));
}

/// A second restore into a store directory one is restoring into is refused,
/// even from another backup directory.
#[test]
fn a_second_restore_into_a_store_directory_being_restored_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let (first, second) = (root.path().join("first"), root.path().join("second"));
    let store = RegolithStore::open(&data).unwrap();
    run(write(&store, b"key", b"value"));
    run(create_backup(&backups_of(&store, &first))).unwrap();
    run(create_backup(&backups_of(&store, &second))).unwrap();
    let into = root.path().join("restored");
    let options = RegolithStoreOptions::default();
    let (hold, point) = held();

    std::thread::scope(|scope| {
        let restoring = scope.spawn(|| {
            let _arrived = SetOnDrop(&point.reached);
            restore_holding(&first, None, &into, &options, &hold)
        });
        let _released = SetOnDrop(&point.release);
        wait(&point.reached);
        assert_eq!(
            refusal(restore(&second, None, &into, &options).unwrap_err()),
            format!(
                "store directory {} is being restored by another process",
                into.display()
            )
        );
        point.release.set();
        restoring.join().unwrap().unwrap();
    });
    assert!(RegolithStore::open(&into).is_ok());
}

/// What a restore killed while copying leaves in `into`: its mark, its lock
/// file, some of the tables, and the store a node's open would have made
/// there.
fn cut_short(into: &Path) {
    std::fs::create_dir_all(into.join("sst")).unwrap();
    std::fs::write(into.join(RESTORING), b"").unwrap();
    std::fs::write(into.join(LOCK), b"REGOLOCK").unwrap();
    std::fs::write(into.join("sst").join("000007.sst"), b"half").unwrap();
    std::fs::write(into.join("MANIFEST"), b"not whole").unwrap();
}

/// A store directory a restore cut short does not open: it is marked, and
/// opening it changes nothing in it.
#[test]
fn a_store_does_not_open_where_a_restore_was_cut_short() {
    let root = tempfile::tempdir().unwrap();
    let into = root.path().join("restored");
    cut_short(&into);
    let left = tree(&into);
    assert_eq!(
        RegolithStore::open(&into).err().map(refusal),
        Some(format!(
            "a store restore into {} was cut short: run defradb storage restore again",
            into.display()
        ))
    );
    assert_eq!(tree(&into), left);
}

/// The next restore into a store directory a restore cut short clears it and
/// restores whole.
#[test]
fn the_next_restore_clears_what_a_restore_cut_short_left() {
    run(async {
        let root = tempfile::tempdir().unwrap();
        let (data, dir) = (root.path().join("data"), root.path().join("backups"));
        let store = RegolithStore::open(&data).unwrap();
        write(&store, b"key", b"value").await;
        create_backup(&backups_of(&store, &dir)).await.unwrap();
        let into = root.path().join("restored");
        cut_short(&into);

        assert_eq!(
            restore(&dir, None, &into, &RegolithStoreOptions::default()).unwrap(),
            1
        );
        assert!(!into.join(RESTORING).exists());
        assert!(!into.join("sst").join("000007.sst").exists());
        let restored = RegolithStore::open(&into).unwrap();
        assert_eq!(
            read(&restored, b"key").await.as_deref(),
            Some(&b"value"[..])
        );
    });
}

/// A restore whose backup directory is inside its store directory, or whose
/// store directory is inside its backup directory, is refused before either
/// is touched: clearing a store directory a restore cut short would remove
/// the backups it reads from.
#[test]
fn a_restore_whose_directories_overlap_is_refused_and_keeps_the_backups() {
    run(async {
        let root = tempfile::tempdir().unwrap();
        let (data, into) = (root.path().join("data"), root.path().join("recovery"));
        let dir = into.join("backups");
        let store = RegolithStore::open(&data).unwrap();
        write(&store, b"key", b"value").await;
        create_backup(&backups_of(&store, &dir)).await.unwrap();
        cut_short(&into);
        let held = entries(&dir);

        let refused = restore(&dir, None, &into, &RegolithStoreOptions::default()).unwrap_err();
        assert_eq!(
            refusal(refused),
            format!(
                "backup directory {} is inside the store directory {}: choose a directory outside it",
                dir.display(),
                into.display()
            )
        );
        assert_eq!(entries(&dir), held, "the backups stay");
        assert!(
            into.join("sst").join("000007.sst").exists(),
            "nothing cleared"
        );

        let inner = dir.join("meta");
        let refused = restore(&dir, None, &inner, &RegolithStoreOptions::default()).unwrap_err();
        assert_eq!(
            refusal(refused),
            format!(
                "store directory {} is inside the backup directory {}: restore into a directory outside it",
                inner.display(),
                dir.display()
            )
        );
        assert_eq!(entries(&dir), held, "the backups stay");
    });
}

/// A restore writes in place: into a store directory that is a link to an
/// empty directory, as a mounted volume is one the restore cannot move a
/// directory onto, the store lands in the directory linked to.
#[cfg(unix)]
#[test]
fn a_restore_writes_the_store_directory_in_place() {
    run(async {
        let root = tempfile::tempdir().unwrap();
        let (data, dir) = (root.path().join("data"), root.path().join("backups"));
        let store = RegolithStore::open(&data).unwrap();
        write(&store, b"key", b"value").await;
        create_backup(&backups_of(&store, &dir)).await.unwrap();
        let (volume, link) = (root.path().join("volume"), root.path().join("link"));
        std::fs::create_dir(&volume).unwrap();
        std::os::unix::fs::symlink(&volume, &link).unwrap();

        restore(&dir, None, &link, &RegolithStoreOptions::default()).unwrap();
        assert!(link.is_symlink());
        assert!(volume.join("MANIFEST").exists());
        let restored = RegolithStore::open(&link).unwrap();
        assert_eq!(
            read(&restored, b"key").await.as_deref(),
            Some(&b"value"[..])
        );
    });
}

/// A node's create or purge holding the backup directory makes a restore
/// from it refuse, writing nothing.
#[test]
fn a_restore_from_a_backup_directory_a_purge_holds_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let (data, dir) = (root.path().join("data"), root.path().join("backups"));
    let store = RegolithStore::open(&data).unwrap();
    run(write(&store, b"key", b"value"));
    let mut backups = backups_of(&store, &dir);
    run(create_backup(&backups)).unwrap();
    let (hold, point) = held();
    backups.hold = hold;
    let into = root.path().join("restored");

    std::thread::scope(|scope| {
        let purging = scope.spawn(|| {
            let _arrived = SetOnDrop(&point.reached);
            run(purge_backups(&backups, 1))
        });
        let _released = SetOnDrop(&point.release);
        wait(&point.reached);
        assert_eq!(
            refusal(restore(&dir, None, &into, &RegolithStoreOptions::default()).unwrap_err()),
            format!(
                "backup directory {} is in use by another process",
                dir.display()
            )
        );
        assert!(!into.exists());
        point.release.set();
        purging.join().unwrap().unwrap();
    });
}

/// Another process creating or purging in the backup directory makes a
/// create and a purge refuse, changing nothing.
#[test]
fn a_backup_directory_another_process_holds_refuses_a_create_and_a_purge() {
    run(async {
        let root = tempfile::tempdir().unwrap();
        let (data, dir) = (root.path().join("data"), root.path().join("backups"));
        let store = RegolithStore::open(&data).unwrap();
        write(&store, b"key", b"value").await;
        let backups = backups_of(&store, &dir);
        create_backup(&backups).await.unwrap();

        // Each lock is its own descriptor, so a second one conflicts as a
        // second process's would.
        let other = regolith::env::std_env().lock_file(&dir, true).unwrap();
        let in_use = format!(
            "backup directory {} is in use by another process",
            dir.display()
        );
        assert_eq!(refusal(create_backup(&backups).await.unwrap_err()), in_use);
        assert_eq!(
            refusal(purge_backups(&backups, 0).await.unwrap_err()),
            in_use
        );
        drop(other);
        assert_eq!(ids(&backups.list().await.unwrap()), vec![1]);
    });
}

/// Creates and purges asked of one node at once take turns: none is refused
/// as if another process held the backup directory.
#[test]
fn creates_and_purges_on_one_node_take_turns() {
    run(async {
        let root = tempfile::tempdir().unwrap();
        let (data, dir) = (root.path().join("data"), root.path().join("backups"));
        let store = RegolithStore::open(&data).unwrap();
        write(&store, b"key", b"value").await;
        let backups = backups_of(&store, &dir);
        let asked = (0..12).map(|n| match n % 3 {
            2 => purge_backups(&backups, 1).left_future(),
            _ => create_backup(&backups)
                .map(|created| created.map(drop))
                .right_future(),
        });
        for done in futures::future::join_all(asked).await {
            done.unwrap();
        }
        purge_backups(&backups, 1).await.unwrap();
        assert_eq!(ids(&backups.list().await.unwrap()), vec![8]);
    });
}

/// Closing the store does not wait for a backup that has not captured it
/// yet: the store closes within its close timeout, and the backup fails.
#[test]
fn closing_the_store_does_not_wait_for_a_backup_that_has_not_captured_it() {
    let root = tempfile::tempdir().unwrap();
    let (data, dir) = (root.path().join("data"), root.path().join("backups"));
    let mut options = RegolithStoreOptions::default();
    options.close_timeout = std::time::Duration::from_millis(20);
    let store = RegolithStore::open_with_options(&data, options).unwrap();
    run(write(&store, b"key", b"value"));
    let mut backups = backups_of(&store, &dir);
    let (hold, point) = held();
    backups.hold = hold;

    std::thread::scope(|scope| {
        let creating = scope.spawn(|| {
            let _arrived = SetOnDrop(&point.reached);
            run(create_backup(&backups))
        });
        let _released = SetOnDrop(&point.release);
        wait(&point.reached);
        run(store.close()).unwrap();
        point.release.set();
        assert!(creating.join().unwrap().is_err());
    });
}

/// A close while a backup copies, with writes that queued a compaction
/// behind the copy, waits for the copy, and no longer: both end.
#[test]
fn a_close_while_a_backup_copies_ends_once_the_copy_does() {
    let root = tempfile::tempdir().unwrap();
    let (data, dir) = (root.path().join("data"), root.path().join("backups"));
    let mut options = RegolithStoreOptions::default();
    // Small tables, merged two at a time: writes during the copy flush
    // tables, and the compaction they call for waits for the copy.
    options.engine = options
        .engine
        .clone()
        .write_buffer_size(16 * 1024)
        .l0_compaction_trigger(2);
    let store = RegolithStore::open_with_options(&data, options).unwrap();
    run(write_many(&store, 0..2_000, 7));
    let backups = backups_of(&store, &dir);

    std::thread::scope(|scope| {
        let creating = scope.spawn(|| run(create_backup(&backups)));
        run(write_many(&store, 2_000..2_400, 9));
        run(store.close()).unwrap();
        // Captured before the close or not, the backup ends.
        drop(creating.join().unwrap());
    });
}

/// A backup directory that is the store directory, or inside it by any
/// name, is refused; one beside it is not.
#[test]
fn a_backup_directory_inside_the_store_directory_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let store = RegolithStore::open(&data).unwrap();
    for dir in [
        data.clone(),
        data.join("backups"),
        root.path()
            .join("elsewhere")
            .join("..")
            .join("data")
            .join("b"),
    ] {
        let refused = StoreBackups::on_disk(&store, Some(dir.clone()))
            .err()
            .map(refusal);
        assert_eq!(
            refused,
            Some(format!(
                "backup directory {} is inside the store directory {}: choose a directory outside it",
                dir.display(),
                data.display()
            ))
        );
    }
    assert!(StoreBackups::on_disk(&store, Some(root.path().join("data-backups"))).is_ok());
}

/// A sealed backup restores only with the at-rest key, and the store it
/// restores opens with that key; restored without it, nothing of the store
/// is written: the store directory holds only its lock file.
#[test]
fn a_store_encrypted_at_rest_restores_only_with_its_key() {
    run(async {
        let root = tempfile::tempdir().unwrap();
        let (data, dir) = (root.path().join("data"), root.path().join("backups"));
        let sealed = RegolithStoreOptions::default().with_encryption_key(KEY);
        let store = RegolithStore::open_with_options(&data, sealed.clone()).unwrap();
        write(&store, b"secret", b"value").await;
        create_backup(&backups_of(&store, &dir)).await.unwrap();

        let into = root.path().join("restored");
        assert_eq!(
            refusal(restore(&dir, None, &into, &RegolithStoreOptions::default()).unwrap_err()),
            "store backup 1 is encrypted at rest: restore it with the node's at-rest encryption key"
        );
        assert_eq!(entries(&into), [LOCK]);
        restore(&dir, None, &into, &sealed).unwrap();
        let restored = RegolithStore::open_with_options(&into, sealed).unwrap();
        assert_eq!(
            read(&restored, b"secret").await.as_deref(),
            Some(&b"value"[..])
        );
    });
}

/// A sealed store's backup in `root`'s `backups`, its store closed.
fn sealed_backup(root: &Path) -> PathBuf {
    let (data, dir) = (root.join("data"), root.join("backups"));
    let sealed = RegolithStoreOptions::default().with_encryption_key(KEY);
    let store = RegolithStore::open_with_options(&data, sealed).unwrap();
    run(write(&store, b"secret", b"value"));
    run(create_backup(&backups_of(&store, &dir))).unwrap();
    run(store.close()).unwrap();
    dir
}

const NEEDS_KEY: &str =
    "store backup 1 is encrypted at rest: restore it with the node's at-rest encryption key";

/// A store a node made in the store directory, and stopped, between the
/// restore's look and its lock is refused once the restore holds the
/// directory, and kept as the node left it.
#[test]
fn a_store_made_between_the_look_and_the_lock_is_refused_and_kept() {
    let root = tempfile::tempdir().unwrap();
    let (data, dir) = (root.path().join("data"), root.path().join("backups"));
    let store = RegolithStore::open(&data).unwrap();
    run(write(&store, b"key", b"backed up"));
    run(create_backup(&backups_of(&store, &dir))).unwrap();
    let into = root.path().join("restored");
    let options = RegolithStoreOptions::default();
    let (hold, point) = held_after_look();

    std::thread::scope(|scope| {
        let restoring = scope.spawn(|| {
            let _arrived = SetOnDrop(&point.reached);
            restore_holding(&dir, None, &into, &options, &hold)
        });
        let _released = SetOnDrop(&point.release);
        wait(&point.reached);
        let node = RegolithStore::open(&into).unwrap();
        run(write(&node, b"key", b"the node's"));
        run(node.close()).unwrap();
        drop(node);
        point.release.set();
        assert_eq!(
            refusal(restoring.join().unwrap().unwrap_err()),
            format!(
                "store directory {} already holds a store: restore into an empty directory",
                into.display()
            )
        );
    });
    let reopened = RegolithStore::open(&into).unwrap();
    assert_eq!(
        run(read(&reopened, b"key")).as_deref(),
        Some(&b"the node's"[..])
    );
}

/// A store directory a restore cut short, which another restore finished
/// and a node then wrote to, both between this restore's look and its lock,
/// is refused once this restore holds it: the mark it looked at is gone, and
/// the store is kept.
#[test]
fn a_restore_does_not_clear_a_store_finished_after_its_look() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let (first, second) = (root.path().join("first"), root.path().join("second"));
    let store = RegolithStore::open(&data).unwrap();
    run(write(&store, b"key", b"backed up"));
    run(create_backup(&backups_of(&store, &first))).unwrap();
    run(create_backup(&backups_of(&store, &second))).unwrap();
    let into = root.path().join("restored");
    cut_short(&into);
    let options = RegolithStoreOptions::default();
    let (hold, point) = held_after_look();

    std::thread::scope(|scope| {
        let restoring = scope.spawn(|| {
            let _arrived = SetOnDrop(&point.reached);
            restore_holding(&first, None, &into, &options, &hold)
        });
        let _released = SetOnDrop(&point.release);
        wait(&point.reached);
        assert_eq!(restore(&second, None, &into, &options).unwrap(), 1);
        let node = RegolithStore::open(&into).unwrap();
        run(write(&node, b"key", b"the node's"));
        run(node.close()).unwrap();
        drop(node);
        point.release.set();
        assert_eq!(
            refusal(restoring.join().unwrap().unwrap_err()),
            format!(
                "store directory {} already holds a store: restore into an empty directory",
                into.display()
            )
        );
    });
    let reopened = RegolithStore::open(&into).unwrap();
    assert_eq!(
        run(read(&reopened, b"key")).as_deref(),
        Some(&b"the node's"[..])
    );
}

/// A restore that fails leaves its lock file, and the directory it made: a
/// node that opened the lock file while the restore held it, and takes its
/// lock once the restore lets go, keeps out a node that comes after it.
#[test]
fn a_failed_restore_keeps_the_lock_file_a_node_may_have_opened() {
    let root = tempfile::tempdir().unwrap();
    let dir = sealed_backup(root.path());
    let into = root.path().join("restored");
    let options = RegolithStoreOptions::default();
    let (hold, point) = held();

    let opened = std::thread::scope(|scope| {
        let restoring = scope.spawn(|| {
            let _arrived = SetOnDrop(&point.reached);
            restore_holding(&dir, None, &into, &options, &hold)
        });
        let _released = SetOnDrop(&point.release);
        wait(&point.reached);
        let opened = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(into.join(LOCK))
            .unwrap();
        point.release.set();
        assert_eq!(refusal(restoring.join().unwrap().unwrap_err()), NEEDS_KEY);
        opened
    });
    assert_eq!(entries(&into), [LOCK]);
    opened.try_lock().unwrap();
    assert!(
        regolith::env::std_env().lock_file(&into, true).is_err(),
        "two holders of one store directory"
    );
}

/// A restore into a store directory a restore cut short that then fails
/// clears what the one cut short wrote and leaves the directory marked, as it
/// found it: a store still does not open there.
#[test]
fn a_failed_restore_into_a_directory_a_restore_cut_short_stays_marked() {
    let root = tempfile::tempdir().unwrap();
    let dir = sealed_backup(root.path());
    let into = root.path().join("restored");
    cut_short(&into);

    assert_eq!(
        refusal(restore(&dir, None, &into, &RegolithStoreOptions::default()).unwrap_err()),
        NEEDS_KEY
    );
    assert_eq!(entries(&into), [LOCK, RESTORING]);
    assert_eq!(
        RegolithStore::open(&into).err().map(refusal),
        Some(format!(
            "a store restore into {} was cut short: run defradb storage restore again",
            into.display()
        ))
    );
}

/// A restore whose store is whole but whose mark will not go fails, and
/// keeps the store it wrote, marked.
#[test]
fn a_restore_whose_mark_will_not_go_keeps_the_whole_store() {
    let root = tempfile::tempdir().unwrap();
    let (data, dir) = (root.path().join("data"), root.path().join("backups"));
    let store = RegolithStore::open(&data).unwrap();
    run(write(&store, b"key", b"value"));
    run(create_backup(&backups_of(&store, &dir))).unwrap();
    let into = root.path().join("restored");
    let options = RegolithStoreOptions::default();
    let (hold, point) = held();

    std::thread::scope(|scope| {
        let restoring = scope.spawn(|| {
            let _arrived = SetOnDrop(&point.reached);
            restore_holding(&dir, None, &into, &options, &hold)
        });
        let _released = SetOnDrop(&point.release);
        wait(&point.reached);
        // A mark that is a directory with something in it is not a file to
        // remove.
        std::fs::remove_file(into.join(RESTORING)).unwrap();
        std::fs::create_dir(into.join(RESTORING)).unwrap();
        std::fs::write(into.join(RESTORING).join("kept"), b"").unwrap();
        point.release.set();
        let failed = refusal(restoring.join().unwrap().unwrap_err());
        assert!(
            failed.starts_with(&format!("failed to finish restoring {}", into.display())),
            "{failed}"
        );
    });
    assert!(into.join("MANIFEST").exists());
    assert!(into.join(RESTORING).exists());
}

/// An open a restore overtook, taking the store directory after the open
/// looked for its mark, reports the restore rather than the lock it met; an
/// open that failed with no mark there reports its own failure.
#[test]
fn an_open_a_restore_overtook_reports_the_restore() {
    let root = tempfile::tempdir().unwrap();
    let into = root.path().join("restored");
    let env = regolith::env::std_env();
    assert!(matches!(
        refused_open(&*env, &into, Error::InvalidRetryIntervals),
        Error::InvalidRetryIntervals
    ));

    let _restoring = env.lock_file(&into, true).unwrap();
    std::fs::write(into.join(RESTORING), b"").unwrap();
    assert_eq!(
        refusal(refused_open(&*env, &into, Error::InvalidRetryIntervals)),
        format!(
            "store directory {} is being restored by another process",
            into.display()
        )
    );
}

/// A listing leaves out a backup whose description is gone, as a purge
/// under way deletes it, and lists one whose description is damaged.
#[cfg(unix)]
#[test]
fn a_list_leaves_out_a_backup_deleted_while_it_reads() {
    run(async {
        let root = tempfile::tempdir().unwrap();
        let (data, dir) = (root.path().join("data"), root.path().join("backups"));
        let store = RegolithStore::open(&data).unwrap();
        write(&store, b"key", b"value").await;
        let backups = backups_of(&store, &dir);
        create_backup(&backups).await.unwrap();

        // A description the listing finds in `meta/` and then cannot read:
        // the walk sees the name, the read finds no file.
        std::os::unix::fs::symlink(
            root.path().join("deleted"),
            dir.join("meta").join("000002.backup"),
        )
        .unwrap();
        std::fs::write(dir.join("meta").join("000003.backup"), b"damaged").unwrap();
        let listed = backups.list().await.unwrap();
        assert_eq!(ids(&listed), vec![1, 3]);
        assert!(matches!(
            listed[1],
            ListedStoreBackup::Unreadable { id: 3, .. }
        ));
    });
}

/// A backup whose description cannot be read is named by its id, with why,
/// rather than reported as a failure: the backup is there.
#[test]
fn a_backup_whose_description_cannot_be_read_is_named() {
    run(async {
        let root = tempfile::tempdir().unwrap();
        let (data, dir) = (root.path().join("data"), root.path().join("backups"));
        let store = RegolithStore::open(&data).unwrap();
        write(&store, b"key", b"value").await;
        create_backup(&backups_of(&store, &dir)).await.unwrap();
        std::fs::write(dir.join("meta").join("000002.backup"), b"damaged").unwrap();

        let engine = open_engine(regolith::env::std_env(), &dir).unwrap();
        assert_eq!(readable(described(&engine, BackupId(1))).id, 1);
        assert!(matches!(
            described(&engine, BackupId(2)),
            ListedStoreBackup::Unreadable { id: 2, .. }
        ));
        assert_eq!(
            described(&engine, BackupId(4)),
            ListedStoreBackup::Unreadable {
                id: 4,
                error: "backup 4 is not listed".into()
            }
        );
    });
}

/// A node without a store on disk, or without a backup directory, refuses
/// every operation and writes nothing.
#[test]
fn a_node_without_a_store_on_disk_or_a_backup_directory_refuses() {
    run(async {
        let memory = StoreBackups::in_memory();
        let in_memory =
            "store backups need a store on disk, and this node keeps its store in memory";
        assert_eq!(
            refusal(create_backup(&memory).await.unwrap_err()),
            in_memory
        );
        assert_eq!(refusal(memory.list().await.unwrap_err()), in_memory);
        assert_eq!(
            refusal(purge_backups(&memory, 1).await.unwrap_err()),
            in_memory
        );

        let root = tempfile::tempdir().unwrap();
        let store = RegolithStore::open(root.path()).unwrap();
        let undirected = StoreBackups::on_disk(&store, None).unwrap();
        let no_dir = "store backups need a backup directory, and this node was started without one";
        assert_eq!(
            refusal(create_backup(&undirected).await.unwrap_err()),
            no_dir
        );
        assert_eq!(refusal(undirected.list().await.unwrap_err()), no_dir);
        assert_eq!(
            refusal(purge_backups(&undirected, 1).await.unwrap_err()),
            no_dir
        );
    });
}

/// A backup or restore that met a full disk says so, whichever way the
/// engine carried the failure.
#[test]
fn a_full_disk_is_storage_full() {
    let full = || std::io::Error::new(ErrorKind::StorageFull, "no space");
    for source in [
        regolith::Error::Io(full()),
        regolith::Error::BackgroundFailed {
            job: "flush",
            hazard: "disk full",
            source: full(),
        },
    ] {
        let error = StoreBackupError::Engine {
            action: "failed to create a store backup".into(),
            source,
        };
        assert!(error.is_storage_full());
    }
    assert!(!StoreBackupError::DirectoryInUse(PathBuf::from("b")).is_storage_full());
}
