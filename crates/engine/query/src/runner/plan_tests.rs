use crate::document::DocumentMapping;
use crate::limits::QueryLimits;
use crate::mapper::Select;
use crate::planner::{Doc, PlanNode};
use crate::Result;
use serde_json::{json, Value as JsonValue};

use super::{build_plan, doc_to_json, PlanAccess, ScanSource};

#[test]
#[mantra_macros::req_test("defra.query.simple.large_read_ownership")]
fn owned_document_rendering_is_byte_identical() {
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    mapping.add(1, "body");
    mapping.add(2, "_deleted");
    mapping.set_type_name("Blob");
    mapping.add_render_key(0, "_docID");
    mapping.add_render_key(1, "body");
    mapping.add_render_key(1, "body_alias");
    mapping.add_render_key(2, "_deleted");
    mapping.add_render_key(3, "__typename");
    mapping.add_render_key(4, "missing");

    let mut doc = Doc::new(2);
    doc.set_doc_id("doc-1");
    doc.set(1, serde_json::json!("large value"));

    let borrowed = json!({
        "_docID": doc.get(0),
        "body": doc.get(1),
        "body_alias": doc.get(1),
        "_deleted": doc.is_deleted(),
        "__typename": "Blob",
        "missing": null,
    });
    let owned = doc_to_json(doc, &mapping).unwrap();
    assert_eq!(
        serde_json::to_vec(&borrowed).unwrap(),
        serde_json::to_vec(&owned).unwrap()
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.large_read_ownership")]
fn owned_rendering_refuses_unrenderable_json_like_borrowed_rendering() {
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "data");
    mapping.add_render_key(0, "data");
    let mut doc = Doc::new(1);
    doc.unrenderable_json = true;

    let error = doc_to_json(doc, &mapping).unwrap_err().to_string();
    assert_eq!(error, document::Error::StoredJsonTooDeep.to_string());
}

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
        PlanAccess {
            acp_filter: None,
            app_read: None,
            query_limits: QueryLimits::default(),
            function_fields: &crate::function_fields::FunctionFields::None,
            computing: None,
        },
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

/// A `Float64` target keeps float arithmetic through the plan: in the stated
/// order `[2^62, 1, -2^62]` cancels to 0, and the total still prints as an
/// integer because every value was whole.
#[test]
fn a_float_sum_target_cancels_through_the_plan() {
    let sdl = "type Score { value: Float }";
    let collections = crate::parse_sdl(sdl).unwrap();
    let collection = collections.first().unwrap();
    let mut select = Select::new(collection.name.clone());
    select.fields.push(crate::mapper::Requestable::Aggregate(
        crate::mapper::Aggregate {
            aggregate_type: crate::mapper::AggregateType::Sum,
            targets: vec![crate::mapper::AggregateTarget::with_field("", "value")],
            filter: None,
            alias: Some("total".to_string()),
        },
    ));
    let target = match &select.fields[0] {
        crate::mapper::Requestable::Aggregate(aggregate) => aggregate.targets[0].clone(),
        _ => unreachable!(),
    };
    assert!(
        crate::plan::aggregate::target_stores_floats(collection, &target),
        "the target is a Float field"
    );
    let mapping = super::build_mapping(&select, collection).unwrap();
    let value_index = mapping.first_index_of_name("value").unwrap();
    let total_index = mapping.try_find_index_from_render_key("total").unwrap();

    let two_pow_62: i64 = 1 << 62;
    let docs: Vec<crate::doc::Doc> = [two_pow_62, 1, -two_pow_62]
        .into_iter()
        .enumerate()
        .map(|(i, value)| {
            let mut doc = crate::doc::Doc::new(mapping.next_index());
            doc.set(0, serde_json::json!(format!("doc{i}")));
            doc.set(value_index, serde_json::json!(value));
            doc
        })
        .collect();

    let mut plan = build_plan(
        &select,
        ScanSource::Docs(docs),
        mapping,
        collection,
        PlanAccess {
            acp_filter: None,
            app_read: None,
            query_limits: QueryLimits::default(),
            function_fields: &crate::function_fields::FunctionFields::None,
            computing: None,
        },
    )
    .unwrap();

    let value = workers::block_on(async {
        plan.init().await.unwrap();
        plan.start().await.unwrap();
        let mut value = serde_json::Value::Null;
        while plan.next().await.unwrap() {
            value = plan.value().get(total_index).cloned().unwrap_or_default();
        }
        value
    })
    .unwrap();

    assert_eq!(value, serde_json::json!(0));
    assert!(
        value.is_i64(),
        "a whole float total still prints as an integer"
    );
}

/// A `Float` target whose operands include a fraction keeps the float
/// spelling its field had before: `0.5 + 0.5` is `1.0`, not `1`.
#[test]
fn a_fractional_float_sum_prints_as_a_float() {
    let sdl = "type Score { value: Float }";
    let collections = crate::parse_sdl(sdl).unwrap();
    let collection = collections.first().unwrap();
    let mut select = Select::new(collection.name.clone());
    select.fields.push(crate::mapper::Requestable::Aggregate(
        crate::mapper::Aggregate {
            aggregate_type: crate::mapper::AggregateType::Sum,
            targets: vec![crate::mapper::AggregateTarget::with_field("", "value")],
            filter: None,
            alias: Some("total".to_string()),
        },
    ));
    let mapping = super::build_mapping(&select, collection).unwrap();
    let value_index = mapping.first_index_of_name("value").unwrap();
    let total_index = mapping.try_find_index_from_render_key("total").unwrap();

    let docs: Vec<crate::doc::Doc> = [0.5_f64, 0.5]
        .into_iter()
        .enumerate()
        .map(|(i, value)| {
            let mut doc = crate::doc::Doc::new(mapping.next_index());
            doc.set(0, serde_json::json!(format!("doc{i}")));
            doc.set(value_index, serde_json::json!(value));
            doc
        })
        .collect();

    let mut plan = build_plan(
        &select,
        ScanSource::Docs(docs),
        mapping,
        collection,
        PlanAccess {
            acp_filter: None,
            app_read: None,
            query_limits: QueryLimits::default(),
            function_fields: &crate::function_fields::FunctionFields::None,
            computing: None,
        },
    )
    .unwrap();

    let value = workers::block_on(async {
        plan.init().await.unwrap();
        plan.start().await.unwrap();
        let mut value = serde_json::Value::Null;
        while plan.next().await.unwrap() {
            value = plan.value().get(total_index).cloned().unwrap_or_default();
        }
        value
    })
    .unwrap();

    assert_eq!(value, serde_json::json!(1.0));
    assert!(!value.is_i64(), "a fractional sum prints as a float");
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
}

/// A 20 MiB field is held once through a read, not twice.
///
/// The render of a row used to clone the value into the response, so the
/// render held two copies. It now moves the value out of the row: the peak
/// is the one copy the row already owned.
#[test]
fn a_large_field_is_held_once_through_a_read() {
    const SIZE: usize = 20 * 1024 * 1024;
    let mapping = blob_mapping();

    counting::begin();
    let row = doc_with_blob("ab".repeat(SIZE / 2));
    let rendered = doc_to_json(row, &mapping).unwrap();
    std::hint::black_box(&rendered);
    let rendered_peak = counting::finish().1;

    println!("one copy rendered, peak {rendered_peak} live");
    // The render also builds the response object, a few hundred bytes; a copy
    // of the field is 20 MiB, so any page-sized slack separates the two.
    const SLACK: usize = 4096;
    assert!(
        rendered_peak < SIZE + SLACK,
        "one copy of a {SIZE}-byte field peaked at {rendered_peak} bytes"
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
