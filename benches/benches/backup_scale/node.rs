//! A development node over an on-disk store, with the engine statistics and
//! properties a phase reads.

use std::path::Path;
use std::sync::Arc;

use db::DB;
use storage::backends::DurabilityMode;
use storage::{RegolithStore, RegolithStoreOptions};

pub struct Node {
    pub db: Arc<DB<RegolithStore>>,
    pub store: Arc<RegolithStore>,
    pub stats: Arc<regolith::Statistics>,
}

/// The node at `path`, created when nothing is there: development mode, the
/// only mode that exports and imports with no access control.
pub async fn open(path: &Path, durability: DurabilityMode) -> Node {
    let stats = Arc::new(regolith::Statistics::with_level(
        regolith::StatsLevel::ExceptHistogramOrTimers,
    ));
    let mut options = RegolithStoreOptions::new().with_durability(durability);
    options.engine = options.engine.statistics(Some(Arc::clone(&stats)));
    let store = Arc::new(RegolithStore::open_with_options(path, options).expect("the store opens"));
    let db = Arc::new(
        DB::open_from_arc_with_options(
            Arc::clone(&store),
            db::DbOptions::new().with_development(true),
        )
        .await
        .expect("the database opens"),
    );
    Node { db, store, stats }
}

impl Node {
    /// An integer engine property, 0 when the engine does not know it.
    pub fn property(&self, name: &str) -> u64 {
        self.store.int_property(name).unwrap_or(0)
    }

    /// A ticker of the engine's statistics.
    pub fn ticker(&self, ticker: regolith::Ticker) -> u64 {
        self.stats.get_ticker(ticker)
    }

    pub async fn close(self) {
        use storage::corekv::Store as _;
        self.db.close().await.expect("the database closes");
        drop(self.db);
        self.store.close().await.expect("the store closes");
    }
}

/// Bytes the files under `path` take.
pub fn disk_bytes(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return std::fs::metadata(path).map_or(0, |meta| meta.len());
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => disk_bytes(&entry.path()),
            _ => entry.metadata().map_or(0, |meta| meta.len()),
        })
        .sum()
}
