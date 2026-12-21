//! Block backup at scale (#4115): an on-disk store of about N blocks is
//! built, exported, verified and restored into an empty node, and each phase
//! reports its wall time, throughput, peak RSS, the most heap it held above
//! what was live when it began, and frames in flight.
//!
//! ```text
//! cargo bench -p benches --bench backup_scale --profile release-fast
//! ```
//!
//! Each phase runs in a process of its own (this binary again, with
//! `DEFRA_BACKUP_SCALE_PHASE` set), so the peak RSS a phase reports
//! (`ru_maxrss`) is that phase's alone. The store holds users with four
//! fields, each created and then updated once, a `@branchable` ledger, a few
//! journal documents with a long history, and an empty collection the
//! contention phase writes to.
//!
//! - `DEFRA_BACKUP_SCALE_BLOCKS`: about how many blocks the store holds
//!   (default 100000); 0 builds the journal documents alone.
//! - `DEFRA_BACKUP_SCALE_HISTORY`: updates of each journal document (default 1000).
//! - `DEFRA_BACKUP_SCALE_HISTORY_DOCS`: journal documents (default 3).
//! - `DEFRA_BACKUP_SCALE_FLUSH_EVERY`: write the memtable out and compact
//!   every this many updates of the first journal (default 0, never): a
//!   long history built alone otherwise folds every update it holds on each
//!   read.
//! - `DEFRA_BACKUP_SCALE_INDEXES`: 0 builds the store with no secondary index.
//!   Required as 0 for `reindex`: that phase creates the indexes the build
//!   would have declared, so with them built already the first creation is a
//!   duplicate and the phase panics rather than measuring a rebuild.
//! - `DEFRA_BACKUP_SCALE_PHASES`: the phases, comma-separated, of `build`,
//!   `export`, `verify`, `restore`, `reindex`, `contention` (default
//!   `build,export,verify,restore`). `reindex` needs
//!   `DEFRA_BACKUP_SCALE_INDEXES=0` on the build it follows.
//! - `DEFRA_BACKUP_SCALE_COLLECTIONS`: the collections the export covers,
//!   comma-separated (default every one).
//! - `DEFRA_BACKUP_SCALE_DIR`: where the stores and the file go (default a
//!   temporary directory, removed at the end); a directory given is kept, so
//!   a later run can start from its store.
//! - `DEFRA_BACKUP_SCALE_WRITERS`: the contention phase's writers (default 16).
//! - `DEFRA_BACKUP_SCALE_CONTENTION_SECS`: how long its baseline writes
//!   (default 30).
//! - `DEFRA_BACKUP_SCALE_RESTORE_DURABILITY=eventual`: the restored node
//!   commits without a sync, to tell sync time from restore work.
//!
//! Every phase prints one JSON line (`backup_scale`); the run ends with a
//! table of them.

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "backup_scale/build.rs"]
mod build;
#[path = "backup_scale/contention.rs"]
mod contention;
#[path = "backup_scale/node.rs"]
mod node;
#[path = "backup_scale/phases.rs"]
mod phases;

/// The allocator the defra binaries ship with, counted: a phase reports the
/// most heap it held above where it started, which, unlike its RSS, leaves
/// out the engine's file mappings.
#[global_allocator]
static ALLOCATOR: defra_perf::measure::CountingAllocator<mimalloc::MiMalloc> =
    defra_perf::measure::CountingAllocator(mimalloc::MiMalloc);

/// The variable that makes this binary run one phase.
const PHASE: &str = "DEFRA_BACKUP_SCALE_PHASE";
/// Where a phase finds the run's directory.
const DIR: &str = "DEFRA_BACKUP_SCALE_DIR";

/// What every phase reads from the environment.
pub struct Plan {
    pub blocks: usize,
    pub history: usize,
    pub history_docs: usize,
    pub flush_every: usize,
    pub indexes: bool,
    pub collections: Vec<String>,
    pub writers: usize,
    pub contention_secs: u64,
    pub dir: PathBuf,
}

impl Plan {
    fn from_env(dir: PathBuf) -> Self {
        let blocks = std::env::var("DEFRA_BACKUP_SCALE_BLOCKS")
            .map_or(100_000, |value| value.parse().expect("a block count"));
        Self {
            blocks,
            history: positive("DEFRA_BACKUP_SCALE_HISTORY", 1_000),
            history_docs: positive("DEFRA_BACKUP_SCALE_HISTORY_DOCS", 3),
            flush_every: std::env::var("DEFRA_BACKUP_SCALE_FLUSH_EVERY")
                .map_or(0, |value| value.parse().expect("an update count")),
            indexes: std::env::var("DEFRA_BACKUP_SCALE_INDEXES").as_deref() != Ok("0"),
            collections: std::env::var("DEFRA_BACKUP_SCALE_COLLECTIONS")
                .map(|value| value.split(',').map(str::to_owned).collect())
                .unwrap_or_default(),
            writers: positive("DEFRA_BACKUP_SCALE_WRITERS", 16),
            contention_secs: positive("DEFRA_BACKUP_SCALE_CONTENTION_SECS", 30) as u64,
            dir,
        }
    }

    pub fn source(&self) -> PathBuf {
        self.dir.join("source")
    }

    pub fn target(&self) -> PathBuf {
        self.dir.join("target")
    }

    pub fn file(&self) -> PathBuf {
        self.dir.join("backup.car")
    }

    pub fn meta(&self) -> PathBuf {
        self.dir.join("meta.json")
    }
}

fn main() {
    if let Ok(phase) = std::env::var(PHASE) {
        let dir = PathBuf::from(std::env::var(DIR).expect("a phase names its directory"));
        let report = phases::run(&phase, &Plan::from_env(dir));
        println!("{}", serde_json::json!({ "backup_scale": report }));
        return;
    }
    let (dir, _temporary) = match std::env::var(DIR) {
        Ok(dir) => (PathBuf::from(dir), None),
        Err(_) => {
            let temporary = tempfile::tempdir().expect("a temporary directory");
            (temporary.path().to_path_buf(), Some(temporary))
        }
    };
    std::fs::create_dir_all(&dir).expect("the run's directory");
    let plan = Plan::from_env(dir.clone());
    println!(
        "{}",
        serde_json::json!({
            "backup_scale_run": {
                "revision": git(&["rev-parse", "HEAD"]),
                "dirty": !git(&["status", "--porcelain"]).is_empty(),
                "host": defra_perf::run_meta::host(),
                "blocks": plan.blocks,
                "history": plan.history,
                "history_docs": plan.history_docs,
                "indexes": plan.indexes,
                "collections": plan.collections,
                "dir": dir,
            }
        })
    );
    let phases = std::env::var("DEFRA_BACKUP_SCALE_PHASES")
        .unwrap_or_else(|_| "build,export,verify,restore".into());
    let mut reports = Vec::new();
    for phase in phases.split(',') {
        reports.push(child(phase, &dir));
    }
    table(&reports);
}

/// Runs `phase` in a process of its own and returns what it reported.
fn child(phase: &str, dir: &Path) -> serde_json::Value {
    let output = Command::new(std::env::current_exe().expect("this binary"))
        .env(PHASE, phase)
        .env(DIR, dir)
        .stderr(std::process::Stdio::inherit())
        .output()
        .expect("the phase's process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "phase {phase} failed: {stdout}");
    let line = stdout
        .lines()
        .rev()
        .find(|line| line.starts_with("{\"backup_scale\""))
        .unwrap_or_else(|| panic!("phase {phase} reported nothing: {stdout}"));
    println!("{line}");
    let value: serde_json::Value = serde_json::from_str(line).expect("a phase's JSON line");
    value["backup_scale"].clone()
}

/// One row per phase: its wall time, rate and peak RSS.
fn table(reports: &[serde_json::Value]) {
    println!(
        "{:<12} {:>10} {:>12} {:>10} {:>10} {:>10} {:>10}",
        "phase", "wall s", "blocks/s", "MB/s", "RSS MiB", "heap MiB", "frames/depth"
    );
    for report in reports {
        let number = |key: &str| report[key].as_f64().unwrap_or(f64::NAN);
        println!(
            "{:<12} {:>10.2} {:>12.0} {:>10.1} {:>10.1} {:>10.1} {:>10}",
            report["phase"].as_str().unwrap_or("?"),
            number("wall_s"),
            number("blocks_per_s"),
            number("mb_per_s"),
            number("peak_rss_bytes") / (1 << 20) as f64,
            number("peak_heap_bytes") / (1 << 20) as f64,
            report
                .get("chunks_between_waits")
                .or_else(|| report.get("upload_frame_capacity"))
                .unwrap_or(&serde_json::Value::Null),
        );
    }
}

/// The positive count the environment variable `name` holds, else `default`.
fn positive(name: &str, default: usize) -> usize {
    let value = std::env::var(name).map_or(default, |s| s.parse().expect(name));
    assert!(value > 0, "{name} must be positive");
    value
}

/// What `git args` prints, trimmed; empty outside a checkout.
fn git(args: &[&str]) -> String {
    Command::new("git")
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default()
}
