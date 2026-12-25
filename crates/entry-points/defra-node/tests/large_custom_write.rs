//! A write to a custom CRDT field holding a multi-MiB value copies that value
//! only a bounded number of times, however large it is.
//!
//! Every update merges a small edit into the stored value. The value itself
//! must be read, materialized and merged, but a write that also clones the
//! document, decodes the stored value into owned buffers or re-folds it to
//! check an operand allocates a whole-value buffer for each, which the
//! allocator keeps once the write ends. This counts the allocations of at
//! least half the value's size, on every thread, that one update makes. The
//! counters are process-wide, so each test holds [`counting_turn`] for its
//! whole run, and one never counts the other's allocations, nor stops its count.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use crdt::stored::{Part, StoredField, ValueKind};
use crdt::{DeltaParts, FieldCrdt, FieldCrdtError, FieldWrite, MergeResult};
use defra_core::{CrdtDelta, CustomDeltaPayload};
use defra_node::{Node, QueryRequest};
use document::{FieldOp, NormalValue};
use schema::{CType, CrdtName, FieldDescription};

struct Counting;

static COUNTING: AtomicBool = AtomicBool::new(false);
static LARGE_FROM: AtomicUsize = AtomicUsize::new(usize::MAX);
static LARGE: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);
static BIGGEST: AtomicUsize = AtomicUsize::new(0);

/// The turn to use the counters: held for a whole test, so a test that runs
/// beside another under `cargo test` neither counts the other's allocations
/// nor turns its counting off mid-measurement.
async fn counting_turn() -> regolith::sync::MutexGuard<'static, ()> {
    static TURN: regolith::sync::Mutex<()> = regolith::sync::Mutex::new(());
    TURN.lock().await
}

fn count(size: usize) {
    if COUNTING.load(Ordering::Relaxed) {
        BYTES.fetch_add(size, Ordering::Relaxed);
        BIGGEST.fetch_max(size, Ordering::Relaxed);
        if size >= LARGE_FROM.load(Ordering::Relaxed) {
            LARGE.fetch_add(1, Ordering::Relaxed);
        }
    }
}

// SAFETY: forwards every call to the system allocator with the same layout;
// counting touches only atomics, so it never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: the caller's contract, passed through.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: the caller's contract, passed through.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        // SAFETY: the caller's contract, passed through.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed through.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const NAME: &str = "appendlog";
const SDL: &str = r#"type Log { body: String @crdt(custom: "appendlog") }"#;

/// A log of text a client appends to in edits: a state type whose write
/// carries only the edit, as a document CRDT's carries its update, and whose
/// merge appends an edit it does not already end with.
struct AppendLog;

fn name() -> CrdtName {
    CrdtName::new(NAME).unwrap()
}

fn text(value: &NormalValue) -> Result<&str, FieldCrdtError> {
    match value {
        NormalValue::Null => Ok(""),
        NormalValue::String(text) => Ok(text),
        _ => Err(FieldCrdtError::Encode("an append log holds text".into())),
    }
}

impl FieldCrdt for AppendLog {
    fn ctype(&self) -> CType {
        CType::Custom(name())
    }

    fn replicates_ops(&self) -> bool {
        false
    }

    fn op(&self, input: NormalValue, _creating: bool) -> Result<FieldOp, FieldCrdtError> {
        text(&input)?;
        Ok(FieldOp::Set(input))
    }

    fn apply(
        &self,
        _field: &FieldDescription,
        current: Option<&NormalValue>,
        op: &FieldOp,
    ) -> Result<NormalValue, FieldCrdtError> {
        let FieldOp::Set(edit) = op else {
            return Err(FieldCrdtError::UnsupportedOp {
                crdt: self.ctype(),
                op: op.name(),
            });
        };
        let current = text(current.unwrap_or(&NormalValue::Null))?;
        Ok(NormalValue::String([current, text(edit)?].concat()))
    }

    fn write<'value>(
        &self,
        value: &'value NormalValue,
        op: Option<&'value FieldOp>,
    ) -> FieldWrite<'value> {
        let data = match op {
            Some(FieldOp::Set(edit)) => edit,
            _ => value,
        };
        FieldWrite { data, merges: true }
    }

    fn encode(&self, data: &NormalValue) -> Result<Vec<u8>, FieldCrdtError> {
        Ok(text(data)?.as_bytes().to_vec())
    }

    fn decode(&self, field: &FieldDescription, data: &[u8]) -> Result<NormalValue, FieldCrdtError> {
        std::str::from_utf8(data)
            .map(|text| NormalValue::String(text.to_owned()))
            .map_err(|error| FieldCrdtError::Decode {
                field: field.name.clone(),
                message: error.to_string(),
            })
    }

    fn delta(&self, parts: DeltaParts<'_>) -> CrdtDelta {
        CrdtDelta::Custom(CustomDeltaPayload {
            crdt: NAME.to_owned(),
            field_name: parts.field_name.to_owned(),
            priority: parts.priority,
            nonce: None,
            collection_version_id: parts.collection_version_id.to_owned(),
            data: parts.data,
        })
    }

    fn state(
        &self,
        field: &FieldDescription,
        priority: u64,
        value: &NormalValue,
    ) -> Result<StoredField, FieldCrdtError> {
        Ok(StoredField {
            name: field.name.clone(),
            kind: ValueKind::Custom(name()),
            priority,
            value: text(value)?.as_bytes().to_vec(),
        })
    }

    fn materialize(&self, state: Part<'_>) -> Option<NormalValue> {
        (state.kind == ValueKind::Custom(name()))
            .then(|| std::str::from_utf8(state.value).ok())
            .flatten()
            .map(|text| NormalValue::String(text.to_owned()))
    }

    fn merge(&self, state: &mut StoredField, incoming: StoredField) -> Option<MergeResult> {
        state.priority = state.priority.max(incoming.priority);
        if state.value.ends_with(&incoming.value) {
            return Some(MergeResult::RejectedTieBreak);
        }
        state.value.extend_from_slice(&incoming.value);
        Some(MergeResult::Applied)
    }

    fn folds_exactly(&self, _state: Part<'_>) -> bool {
        false
    }
}

/// An edit of `len` bytes, distinct for each `seq`.
fn edit(seq: usize, len: usize) -> String {
    let head = format!("<{seq}>");
    format!("{head}{}", "e".repeat(len - head.len()))
}

/// Runs `query` with `variables` bound, so a value the test built (a multi-MiB
/// body, a docID) travels as a GraphQL variable rather than inside the query
/// text. This is GraphQL, not SQL: a body is still a value, and one pasted
/// into the query text would have to be escaped. `"` or `\` in it would change
/// the operation.
async fn execute_with(
    node: &Node,
    query: &str,
    variables: serde_json::Value,
) -> defra_node::QueryResponse {
    node.execute_request(QueryRequest::new(query).with_variables(variables))
        .await
}

struct Writes {
    /// The most whole-value allocations one update made.
    most: usize,
    /// The whole-value allocations of the series.
    copies: usize,
    /// The bytes the series allocated, every size counted.
    bytes: usize,
    /// The wall time of the series.
    seconds: f64,
}

/// Creates a log of `size` bytes, then appends `writes` edits of 1 KiB to it
/// by its DocID, one update each, counting each update's allocations. A first
/// edit lands uncounted: until one does, the value has no operands to merge.
async fn append_series(size: usize, writes: usize) -> Writes {
    let _turn = counting_turn().await;
    let node = Node::builder().with_crdt(AppendLog).build().await.unwrap();
    node.add_collection(SDL).await.unwrap();
    let created = execute_with(
        &node,
        "mutation($body: String) { add_Log(input: {body: $body}) { _docID } }",
        serde_json::json!({ "body": "b".repeat(size) }),
    )
    .await;
    assert!(!created.has_errors(), "{:?}", created.errors);
    let doc_id = created.data.unwrap()["add_Log"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_owned();
    let update = |seq: usize| {
        (
            format!("mutation($body: String) {{ update_Log(docID: \"{doc_id}\", input: {{body: $body}}) {{ _docID }} }}"),
            serde_json::json!({ "body": edit(seq, 1024) }),
        )
    };
    let (query, variables) = update(writes);
    let first = execute_with(&node, &query, variables).await;
    assert!(!first.has_errors(), "{:?}", first.errors);
    LARGE_FROM.store(size / 2, Ordering::Relaxed);
    let mut series = Writes {
        most: 0,
        copies: 0,
        bytes: 0,
        seconds: 0.0,
    };
    let start = Instant::now();
    for seq in 0..writes {
        let (query, variables) = update(seq);
        LARGE.store(0, Ordering::Relaxed);
        BYTES.store(0, Ordering::Relaxed);
        COUNTING.store(true, Ordering::Relaxed);
        let updated = execute_with(&node, &query, variables).await;
        COUNTING.store(false, Ordering::Relaxed);
        assert!(!updated.has_errors(), "{:?}", updated.errors);
        let copies = LARGE.load(Ordering::Relaxed);
        series.most = series.most.max(copies);
        series.copies += copies;
        series.bytes += BYTES.load(Ordering::Relaxed);
    }
    series.seconds = start.elapsed().as_secs_f64();
    let read = node.execute("{ Log { body } }").await;
    let body = read.data.unwrap()["Log"][0]["body"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut expected = "b".repeat(size);
    expected.push_str(&edit(writes, 1024));
    for seq in 0..writes {
        expected.push_str(&edit(seq, 1024));
    }
    assert!(
        body == expected,
        "every edit lands once, in order: {} bytes, expected {}",
        body.len(),
        expected.len()
    );
    node.shutdown().await.unwrap();
    series
}

/// An update reads the stored value five times in its transaction, each read
/// merging the value's pending operands (a copy of the field's state and the
/// merged value) and four of them materializing the field's text; the update
/// then computes the new text twice, keeps the old document once and tries
/// its operand on a copy of the field's stored state. Each copy above those
/// eighteen is one this bounds.
#[test]
fn an_update_copies_a_large_custom_value_a_bounded_number_of_times() {
    let writes = workers::block_on(append_series(3 << 20, 4)).unwrap();
    assert!(
        writes.most <= 18,
        "an update of a 3 MiB custom value made {} whole-value allocations",
        writes.most
    );
}

/// A read folds a native field's pending operands into a copy of its state
/// the size of that state: the merge puts the operand's value in its place,
/// so room for every pending operand would be allocated and never used.
#[test]
fn a_read_reserves_no_room_for_operands_a_native_merge_replaces() {
    const SIZE: usize = 1 << 20;
    const WRITES: usize = 8;
    workers::block_on(async {
        let _turn = counting_turn().await;
        let node = Node::builder().build().await.unwrap();
        node.add_collection("type Note { body: String }")
            .await
            .unwrap();
        let created = execute_with(
            &node,
            "mutation($body: String) { add_Note(input: {body: $body}) { _docID } }",
            serde_json::json!({ "body": "b".repeat(SIZE) }),
        )
        .await;
        assert!(!created.has_errors(), "{:?}", created.errors);
        let doc_id = created.data.unwrap()["add_Note"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();
        for seq in 0..WRITES {
            let updated = execute_with(
                &node,
                &format!(
                    "mutation($body: String) {{ update_Note(docID: \"{doc_id}\", input: {{body: $body}}) {{ _docID }} }}"
                ),
                serde_json::json!({ "body": edit(seq, SIZE) }),
            )
            .await;
            assert!(!updated.has_errors(), "{:?}", updated.errors);
        }
        BIGGEST.store(0, Ordering::Relaxed);
        COUNTING.store(true, Ordering::Relaxed);
        let read = node.execute("{ Note { body } }").await;
        COUNTING.store(false, Ordering::Relaxed);
        let body = read.data.unwrap()["Note"][0]["body"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(body == edit(WRITES - 1, SIZE), "the last write wins");
        let biggest = BIGGEST.load(Ordering::Relaxed);
        assert!(
            biggest < 2 * SIZE,
            "a read of a 1 MiB field with {WRITES} pending operands made a {biggest}-byte allocation"
        );
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

/// Moving a selected document through rendering must not clone its values.
#[test]
#[mantra_macros::req_test("defra.query.simple.large_read_ownership")]
fn a_large_read_makes_a_bounded_number_of_whole_value_allocations() {
    const SIZE: usize = 20 << 20;
    workers::block_on(async {
        let _turn = counting_turn().await;
        let node = Node::builder()
            .with_compiled_queries(false)
            .build()
            .await
            .unwrap();
        node.add_collection("type Blob { body: String }")
            .await
            .unwrap();
        let body = "b".repeat(SIZE);
        let created = execute_with(
            &node,
            "mutation($body: String) { add_Blob(input: {body: $body}) { _docID } }",
            serde_json::json!({ "body": body }),
        )
        .await;
        assert!(!created.has_errors(), "{:?}", created.errors);

        LARGE_FROM.store(SIZE / 2, Ordering::Relaxed);
        LARGE.store(0, Ordering::Relaxed);
        COUNTING.store(true, Ordering::Relaxed);
        let first = node.execute("{ Blob { body } }").await;
        COUNTING.store(false, Ordering::Relaxed);
        assert!(!first.has_errors(), "{:?}", first.errors);
        let copies = LARGE.load(Ordering::Relaxed);
        eprintln!("planner 20 MiB read: {copies} allocations of at least 10 MiB");

        let second = node.execute("{ Blob { body } }").await;
        assert!(!second.has_errors(), "{:?}", second.errors);
        let data = first.data.as_ref().unwrap();
        assert_eq!(data["Blob"].as_array().unwrap().len(), 1);
        let returned = data["Blob"][0]["body"].as_str().unwrap();
        assert_eq!(returned.len(), SIZE);
        assert!(returned.bytes().all(|byte| byte == b'b'));
        assert_eq!(first.data, second.data, "responses stay byte-identical");
        assert!(
            copies <= 3,
            "a 20 MiB read made {copies} whole-value allocations"
        );
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

/// Prints the whole-value allocations and bytes allocated per update, and the
/// wall time of a series of updates, at 1, 2 and 4 MiB.
#[test]
#[ignore = "a measurement, run on demand"]
fn measure_update_series() {
    const WRITES: usize = 50;
    for mib in [1usize, 2, 4] {
        let writes = workers::block_on(append_series(mib << 20, WRITES)).unwrap();
        println!(
            "{mib} MiB: {:.1} whole-value allocations and {} bytes allocated per update, \
             {WRITES} updates in {:.3} s",
            writes.copies as f64 / WRITES as f64,
            writes.bytes / WRITES,
            writes.seconds
        );
    }
}
