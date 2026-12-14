use crate::document::DocumentMapping;
use crate::limits::QueryLimits;
use crate::mapper::Select;
use crate::planner::{Doc, PlanNode};
use crate::Result;
use serde_json::{json, Value as JsonValue};

use super::{build_plan, doc_to_json, ScanSource};

#[test]
fn a_chunk_collection_is_refused_off_the_planner() {
    let sdl = "type Article { body: String @chunk(maxChars: 64) }";
    let collections = crate::parse_sdl(sdl).unwrap();
    let chunks_col = collections
        .iter()
        .find(|collection| collection.chunk_of.is_some())
        .unwrap();

    let refused = build_plan(
        &Select::new(chunks_col.name.clone()),
        ScanSource::Docs(Vec::new()),
        DocumentMapping::default(),
        chunks_col,
        None,
        None,
        QueryLimits::default(),
    );

    let Err(error) = refused else {
        panic!("a chunk collection must not get a plan here");
    };
    assert!(
        error
            .to_string()
            .contains("must be read through the planner"),
        "{error}"
    );
}

/// Two render keys on one field are aliases of one value, so both render it.
///
/// The last of them moves the value out of the row and the earlier one copies
/// what it reads, so an alias must not come out null.
#[test]
fn aliases_of_one_field_each_render_its_value() {
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    mapping.add(1, "state");
    mapping.add_render_key(1, "state");
    mapping.add_render_key(1, "state_alias");

    let mut doc = Doc::new(2);
    doc.set(0, json!("doc-1"));
    doc.set(1, json!("the state"));

    let rendered = doc_to_json(doc, &mapping).unwrap();
    assert_eq!(rendered["state"], json!("the state"));
    assert_eq!(rendered["state_alias"], json!("the state"));
}

fn blob_mapping() -> DocumentMapping {
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    mapping.add(1, "state");
    mapping.add_render_key(0, "_docID");
    mapping.add_render_key(1, "state");
    mapping
}

fn doc_with_blob(blob: String) -> Doc {
    let mut doc = Doc::new(2);
    doc.set(0, json!("doc-1"));
    doc.set(1, JsonValue::String(blob));
    doc
}

/// A 20 MiB field is handed from the row into the response, not copied.
///
/// This is the whole of the read-path saving for a large value: the rendered
/// string is the row's own allocation. Any copy added between the scan and the
/// render breaks the pointer identity asserted here.
#[test]
fn a_rendered_field_is_the_rows_own_allocation() {
    let blob = "ab".repeat(10 * 1024 * 1024);
    let original = blob.as_ptr();

    let rendered = doc_to_json(doc_with_blob(blob), &blob_mapping()).unwrap();
    let state = rendered["state"].as_str().unwrap();
    assert_eq!(state.len(), 20 * 1024 * 1024);
    assert_eq!(
        state.as_ptr(),
        original,
        "the rendered value must be the row's own allocation"
    );
}

mod counting {
    //! Bytes allocated on this thread while a closure runs.
    //!
    //! Pass-through to the system allocator; the two thread-locals are
    //! const-initialized and own nothing, so counting never allocates.

    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    thread_local! {
        static COUNTING: Cell<bool> = const { Cell::new(false) };
        static BYTES: Cell<usize> = const { Cell::new(0) };
        static LIVE: Cell<isize> = const { Cell::new(0) };
        static PEAK: Cell<isize> = const { Cell::new(isize::MIN) };
    }

    fn live(delta: isize) {
        LIVE.with(|live| {
            let now = live.get() + delta;
            live.set(now);
            PEAK.with(|peak| peak.set(peak.get().max(now)));
        });
    }

    pub struct Allocator;

    // SAFETY: every call forwards to the system allocator with the same
    // layout, touching only the counting thread-locals around it.
    unsafe impl GlobalAlloc for Allocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            if COUNTING.with(Cell::get) {
                BYTES.with(|bytes| bytes.set(bytes.get() + layout.size()));
                live(layout.size() as isize);
            }
            // SAFETY: the caller's contract, passed through.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            if COUNTING.with(Cell::get) {
                live(-(layout.size() as isize));
            }
            // SAFETY: the caller's contract, passed through.
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            if COUNTING.with(Cell::get) {
                if new_size > layout.size() {
                    BYTES.with(|bytes| bytes.set(bytes.get() + new_size - layout.size()));
                }
                live(new_size as isize - layout.size() as isize);
            }
            // SAFETY: the caller's contract, passed through.
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: Allocator = Allocator;

    /// Start counting allocations on this thread.
    pub fn begin() {
        BYTES.with(|bytes| bytes.set(0));
        LIVE.with(|live| live.set(0));
        PEAK.with(|peak| peak.set(isize::MIN));
        COUNTING.with(|on| on.set(true));
    }

    /// Stop counting, returning the bytes allocated since [`begin`] and the
    /// most of them that were live at once.
    pub fn finish() -> (usize, usize) {
        COUNTING.with(|on| on.set(false));
        let now = LIVE.with(Cell::get);
        let peak = PEAK.with(Cell::get).max(now).max(0);
        (
            BYTES.with(Cell::get),
            usize::try_from(peak).unwrap_or(usize::MAX),
        )
    }

    /// Bytes `work` allocated on this thread.
    pub fn allocated_bytes(work: impl FnOnce()) -> usize {
        begin();
        work();
        finish().0
    }
}

/// A 20 MiB field is held once through a read, not twice.
///
/// The row the select node used to keep cost one copy of the value per row,
/// and the render used to clone the value again, so a read held two. Both now
/// move the row's own string into the response: the peak is the row alone,
/// which is one copy of the field saved per row.
#[test]
fn a_large_field_is_held_once_through_a_read() {
    const SIZE: usize = 20 * 1024 * 1024;
    let mapping = blob_mapping();
    let make_row = || doc_with_blob("ab".repeat(SIZE / 2));

    // What a read used to do: clone the row, then clone the value again.
    counting::begin();
    {
        let row = make_row();
        let copy = row.deep_clone();
        std::hint::black_box(&copy);
    }
    let (copied, copied_peak) = counting::finish();

    // What it does now: the render moves the value out of the row.
    counting::begin();
    {
        let row = make_row();
        let rendered = doc_to_json(row, &mapping).unwrap();
        std::hint::black_box(&rendered);
    }
    let (moved, moved_peak) = counting::finish();

    println!(
        "two copies: {copied} bytes, peak {copied_peak} live; \
         one copy: {moved} bytes, peak {moved_peak} live"
    );
    // The render also builds the response object, a few hundred bytes; a copy
    // of the field is 20 MiB, so any page-sized slack separates the two.
    const SLACK: usize = 4096;
    assert!(
        copied_peak >= 2 * SIZE,
        "two copies of a {SIZE}-byte field peaked at {copied_peak} bytes"
    );
    assert!(
        moved_peak < SIZE + SLACK,
        "one copy of a {SIZE}-byte field peaked at {moved_peak} bytes"
    );
    assert!(
        copied - moved >= SIZE - SLACK,
        "the copying path allocated {copied} bytes and the moving path {moved}, \
         which is less than the {SIZE} bytes one copy costs"
    );
}

/// A select node hands its source's row on rather than copying it.
///
/// The source moves a 20 MiB row out of itself; the select node must pass
/// that row on, so pulling it allocates none of the field.
#[test]
fn a_select_node_passes_the_row_it_was_given() {
    struct OneRow {
        mapping: DocumentMapping,
        row: Option<Doc>,
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl PlanNode for OneRow {
        async fn init(&mut self) -> Result<()> {
            Ok(())
        }
        async fn start(&mut self) -> Result<()> {
            Ok(())
        }
        async fn next(&mut self) -> Result<bool> {
            Ok(self.row.is_some())
        }
        fn value(&self) -> &Doc {
            self.row.as_ref().expect("a row after next()")
        }
        fn take_value(&mut self) -> Doc {
            self.row.take().expect("a row after next()")
        }
        async fn close(&mut self) -> Result<()> {
            Ok(())
        }
        fn source(&self) -> Option<&dyn PlanNode> {
            None
        }
        fn document_map(&self) -> &DocumentMapping {
            &self.mapping
        }
        fn kind(&self) -> &'static str {
            "oneRow"
        }
    }

    workers::block_on(async {
        const SIZE: usize = 20 * 1024 * 1024;
        let mapping = blob_mapping();
        let source = OneRow {
            mapping: mapping.clone(),
            row: Some(doc_with_blob("ab".repeat(SIZE / 2))),
        };
        let mut select = crate::plan::SelectNode::new(Box::new(source), mapping);

        select.init().await.unwrap();
        select.start().await.unwrap();

        counting::begin();
        assert!(select.next().await.unwrap());
        let cost = counting::finish().0;

        let state = select.value().get(1).unwrap().as_str().unwrap();
        assert_eq!(state.len(), SIZE);
        assert!(
            cost < SIZE / 100,
            "pulling a {SIZE}-byte row through a select node allocated {cost} bytes"
        );
    })
    .unwrap();
}
