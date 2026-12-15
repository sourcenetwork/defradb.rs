//! The heap an export holds for one document does not grow with the
//! document's history (`defra.backup.car.export.long_history`): a history
//! longer than the export writes from memory is written in segments, so two
//! long histories, one twice the other, cost the export about the same heap.
//!
//! A binary of its own: it counts every allocation of the process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use db::DB;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use rapidhash::{HashSetExt as _, RapidHashSet};
use storage::backends::DurabilityMode;
use storage::{RegolithStore, RegolithStoreOptions};

/// The system allocator, with the bytes live now and the most live since
/// the last reset.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call forwards to the system allocator with the layout it was
// given; the counters are plain atomics.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(live, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size > layout.size() {
            let grown = new_size - layout.size();
            let live = LIVE.fetch_add(grown, Ordering::Relaxed) + grown;
            PEAK.fetch_max(live, Ordering::Relaxed);
        } else {
            LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Bytes of each journal entry: large, so what holding a history costs
/// stands above what every export holds (its snapshot, its compressor).
const ENTRY: usize = 64 << 10;

/// A development database in `dir` holding one journal updated `updates`
/// times, compacted, with no block cache: a read of a block the memtable
/// holds allocates nothing, one from a table does, and a cache would keep
/// what the export read whether it holds it or not.
async fn journal(dir: &std::path::Path, updates: usize) -> Arc<DB<RegolithStore>> {
    let mut options = RegolithStoreOptions::new().with_durability(DurabilityMode::Eventual);
    // No block cache: a read's bytes are live only while a reader holds them.
    options.engine = options.engine.block_cache_size(0);
    let store = Arc::new(RegolithStore::open_with_options(dir, options).unwrap());
    let database = Arc::new(
        DB::open_from_arc_with_options(
            Arc::clone(&store),
            db::DbOptions::new().with_development(true),
        )
        .await
        .unwrap(),
    );
    database
        .add_collection(
            &defra_core::RequestContext::ambient(),
            "type Journal { entry: String }",
        )
        .await
        .unwrap();
    let version = database
        .get_collection("Journal")
        .unwrap()
        .unwrap()
        .schema_arc();
    let mutator = db::write::autocommit::AutoCommitMutator::new(Arc::clone(&database));
    let mut doc = Document::new(Arc::clone(&version));
    doc.set("entry", NormalValue::String("day 0".into()))
        .unwrap();
    let id = mutator.create("Journal", doc).await.unwrap().doc_id;
    let mut modified = RapidHashSet::new();
    modified.insert("entry".to_owned());
    for day in 1..=updates {
        let mut doc = Document::with_id(id.clone(), Arc::clone(&version));
        doc.set("entry", NormalValue::String(entry(day))).unwrap();
        mutator
            .update("Journal", doc, modified.clone())
            .await
            .unwrap();
    }
    store.compact().await.unwrap();
    database
}

/// The entry of day `day`.
fn entry(day: usize) -> String {
    format!("day {day} {}", "x".repeat(ENTRY))
}

/// The most heap the export of `database` held above what was live when it
/// began, and how many bytes its file has. The file is counted, not kept.
async fn export_peak(database: &Arc<DB<RegolithStore>>) -> (usize, usize) {
    let base = LIVE.load(Ordering::SeqCst);
    PEAK.store(base, Ordering::SeqCst);
    let mut stream = db::backup::export_backup(database, db::backup::ExportOptions::default())
        .await
        .unwrap();
    let mut bytes = 0;
    while let Some(chunk) = stream.next().await.unwrap() {
        bytes += chunk.len();
    }
    (PEAK.load(Ordering::SeqCst).saturating_sub(base), bytes)
}

#[test]
#[mantra_macros::req_test("defra.backup.car.export.long_history")]
fn an_exports_heap_does_not_grow_with_a_documents_history() {
    workers::block_on(async {
        let (long_dir, longer_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let long = journal(long_dir.path(), 100).await;
        let longer = journal(longer_dir.path(), 200).await;
        let (long_peak, long_bytes) = export_peak(&long).await;
        let (longer_peak, longer_bytes) = export_peak(&longer).await;
        assert!(
            longer_bytes > long_bytes * 3 / 2,
            "the longer file holds more"
        );
        // Held whole, the second history's 100 extra entries would cost
        // their bytes: six and a half megabytes.
        assert!(
            longer_peak < long_peak + (3 << 20),
            "an export of twice the history held {longer_peak} bytes, against {long_peak}"
        );
    })
    .unwrap();
}
