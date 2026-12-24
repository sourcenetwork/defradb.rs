//! The cutter runtime's contract: a module is refused or stopped, never left to cut differently.

use sha2::{Digest, Sha256};
use wasmtime::ResourceLimiter;

use super::{CompiledCutter, CutData, CutterRuntime};
use crate::engine::WasmSandboxConfig;
use crate::Error;

/// Passes the record it is given back unchanged: `alloc` returns 1024 and
/// `cut` returns its argument.
const PASSTHROUGH_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f,
    0x03, 0x03, 0x02, 0x00, 0x00, 0x05, 0x03, 0x01, 0x00, 0x01, 0x07, 0x18, 0x03, 0x06, 0x6d, 0x65,
    0x6d, 0x6f, 0x72, 0x79, 0x02, 0x00, 0x05, 0x61, 0x6c, 0x6c, 0x6f, 0x63, 0x00, 0x00, 0x03, 0x63,
    0x75, 0x74, 0x00, 0x01, 0x0a, 0x0c, 0x02, 0x05, 0x00, 0x41, 0x80, 0x08, 0x0b, 0x04, 0x00, 0x20,
    0x00, 0x0b,
];

/// The passthrough shape, with a `cut` that never returns.
const LOOPING_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f,
    0x03, 0x03, 0x02, 0x00, 0x00, 0x05, 0x03, 0x01, 0x00, 0x01, 0x07, 0x18, 0x03, 0x06, 0x6d, 0x65,
    0x6d, 0x6f, 0x72, 0x79, 0x02, 0x00, 0x05, 0x61, 0x6c, 0x6c, 0x6f, 0x63, 0x00, 0x00, 0x03, 0x63,
    0x75, 0x74, 0x00, 0x01, 0x0a, 0x11, 0x02, 0x05, 0x00, 0x41, 0x80, 0x08, 0x0b, 0x09, 0x00, 0x03,
    0x40, 0x0c, 0x00, 0x0b, 0x41, 0x00, 0x0b, 0x00, 0x0d, 0x04, 0x6e, 0x61, 0x6d, 0x65, 0x03, 0x06,
    0x01, 0x01, 0x01, 0x00, 0x01, 0x6c,
];

/// Returns a record past the end of its memory instead of one it wrote.
const OUT_OF_BOUNDS_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f,
    0x03, 0x03, 0x02, 0x00, 0x00, 0x05, 0x03, 0x01, 0x00, 0x01, 0x07, 0x18, 0x03, 0x06, 0x6d, 0x65,
    0x6d, 0x6f, 0x72, 0x79, 0x02, 0x00, 0x05, 0x61, 0x6c, 0x6c, 0x6f, 0x63, 0x00, 0x00, 0x03, 0x63,
    0x75, 0x74, 0x00, 0x01, 0x0a, 0x10, 0x02, 0x05, 0x00, 0x41, 0x80, 0x08, 0x0b, 0x08, 0x00, 0x41,
    0xff, 0xff, 0xff, 0xff, 0x07, 0x0b,
];

/// The passthrough shape without a `cut` export.
const NO_CUT_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f,
    0x03, 0x02, 0x01, 0x00, 0x05, 0x03, 0x01, 0x00, 0x01, 0x07, 0x12, 0x02, 0x06, 0x6d, 0x65, 0x6d,
    0x6f, 0x72, 0x79, 0x02, 0x00, 0x05, 0x61, 0x6c, 0x6c, 0x6f, 0x63, 0x00, 0x00, 0x0a, 0x07, 0x01,
    0x05, 0x00, 0x41, 0x80, 0x08, 0x0b,
];

/// The passthrough shape, with `cut` importing a host function.
const IMPORTING_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x09, 0x02, 0x60, 0x00, 0x00, 0x60, 0x01,
    0x7f, 0x01, 0x7f, 0x02, 0x0d, 0x01, 0x04, 0x6c, 0x65, 0x6e, 0x73, 0x04, 0x6e, 0x65, 0x78, 0x74,
    0x00, 0x00, 0x03, 0x02, 0x01, 0x01, 0x05, 0x03, 0x01, 0x00, 0x01, 0x07, 0x10, 0x02, 0x06, 0x6d,
    0x65, 0x6d, 0x6f, 0x72, 0x79, 0x02, 0x00, 0x03, 0x63, 0x75, 0x74, 0x00, 0x01, 0x0a, 0x08, 0x01,
    0x06, 0x00, 0x10, 0x00, 0x41, 0x00, 0x0b, 0x00, 0x0e, 0x04, 0x6e, 0x61, 0x6d, 0x65, 0x01, 0x07,
    0x01, 0x00, 0x04, 0x6e, 0x65, 0x78, 0x74,
];

fn runtime() -> CutterRuntime {
    CutterRuntime::new().expect("a runtime under the restrictive sandbox")
}

fn compiled(wasm: &[u8]) -> CompiledCutter {
    runtime().compile(wasm).expect("a cutter module")
}

#[test]
fn a_module_is_identified_by_the_hash_of_its_bytes() {
    let runtime = runtime();
    let first = runtime.compile(PASSTHROUGH_WASM).expect("a cutter module");
    let second = runtime.compile(PASSTHROUGH_WASM).expect("a cutter module");
    assert_eq!(first.hash(), second.hash());
    assert_eq!(first.hash().len(), 64);
    assert_eq!(first.hash(), hex::encode(Sha256::digest(PASSTHROUGH_WASM)));
    assert_ne!(
        first.hash(),
        runtime
            .compile(LOOPING_WASM)
            .expect("a cutter module")
            .hash()
    );
}

#[test]
fn a_cut_hands_the_module_its_record_and_reads_the_one_it_returns() {
    let cutter = compiled(PASSTHROUGH_WASM);
    let payload = br#"{"text":"One. Two."}"#;
    let out = cutter.cut(payload).expect("a cut");
    assert_eq!(out, payload);
}

#[test]
fn a_module_that_imports_anything_is_refused_by_name() {
    let error = runtime().compile(IMPORTING_WASM).expect_err("a refusal");
    assert!(
        matches!(&error, Error::InvalidConfig(reason) if reason.contains("imports 'lens::next'")),
        "{error}"
    );
}

#[test]
fn a_module_that_exports_no_cut_is_refused_by_name() {
    let error = runtime().compile(NO_CUT_WASM).expect_err("a refusal");
    assert!(
        matches!(&error, Error::InvalidConfig(reason) if reason.contains("no 'cut'")),
        "{error}"
    );
}

#[test]
fn a_record_past_the_modules_memory_is_refused() {
    let cutter = compiled(OUT_OF_BOUNDS_WASM);
    let error = cutter.cut(b"{}").expect_err("a record outside memory");
    assert!(matches!(error, Error::WasmExecution(_)), "{error}");
}

#[test]
fn a_cut_past_its_fuel_is_stopped_and_named() {
    let sandbox = WasmSandboxConfig {
        fuel_budget: Some(1_000),
        ..WasmSandboxConfig::restrictive()
    };
    let runtime = CutterRuntime::with_sandbox(Some(sandbox)).expect("a runtime");
    let cutter = runtime.compile(LOOPING_WASM).expect("a cutter module");
    let error = cutter.cut(b"{}").expect_err("a stopped cut");
    assert!(matches!(error, Error::CutFuelLimit), "{error}");
}

#[test]
fn a_cut_past_its_epoch_deadline_is_stopped_and_named() {
    let sandbox = WasmSandboxConfig {
        fuel_budget: None,
        epoch_deadline_ticks: Some(1),
        epoch_tick_period: Some(std::time::Duration::from_millis(10)),
        ..WasmSandboxConfig::restrictive()
    };
    let runtime = CutterRuntime::with_sandbox(Some(sandbox)).expect("a runtime");
    let cutter = runtime.compile(LOOPING_WASM).expect("a cutter module");
    let error = cutter.cut(b"{}").expect_err("a stopped cut");
    assert!(matches!(error, Error::CutTimeLimit), "{error}");
}

/// The passthrough module with its `cut` export a memory instead of a function.
fn cut_as_memory() -> Vec<u8> {
    let mut wasm = PASSTHROUGH_WASM.to_vec();
    let at = wasm
        .windows(6)
        .position(|w| w == [0x03, 0x63, 0x75, 0x74, 0x00, 0x01])
        .expect("the cut export of the passthrough module");
    wasm[at..at + 6].copy_from_slice(&[0x03, 0x63, 0x75, 0x74, 0x02, 0x00]);
    wasm
}

/// The passthrough module with its one function type taking two i32 arguments.
fn alloc_taking_two() -> Vec<u8> {
    let mut wasm = PASSTHROUGH_WASM.to_vec();
    let at = wasm
        .windows(8)
        .position(|w| w == [0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f])
        .expect("the type section of the passthrough module");
    wasm.splice(
        at..at + 8,
        [0x01, 0x07, 0x01, 0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7f],
    );
    wasm
}

#[test]
fn a_module_whose_cut_is_not_a_function_is_refused_by_name() {
    let error = runtime().compile(&cut_as_memory()).expect_err("a refusal");
    assert!(
        matches!(&error, Error::InvalidConfig(reason) if reason.contains("'cut'")),
        "{error}"
    );
}

#[test]
fn a_module_whose_alloc_takes_two_arguments_is_refused_by_name() {
    let error = runtime()
        .compile(&alloc_taking_two())
        .expect_err("a refusal");
    assert!(
        matches!(&error, Error::InvalidConfig(reason) if reason.contains("'alloc'")),
        "{error}"
    );
}

#[test]
fn two_memories_share_one_budget() {
    let mut data = CutData::new(Some(64 << 20));
    assert!(data.memory_growing(0, 40 << 20, None).unwrap());
    assert!(!data.memory_growing(0, 40 << 20, None).unwrap());
    assert!(data.memory_growing(40 << 20, 50 << 20, None).unwrap());
}

#[test]
fn a_rejected_growth_does_not_spend_the_budget() {
    let mut data = CutData::new(Some(64 << 20));
    // The memory's own maximum refuses a growth the shared budget would allow.
    assert!(!data.memory_growing(0, 64 << 20, Some(32 << 20)).unwrap());
    // The refused growth spent nothing, so a smaller one still fits.
    assert!(data.memory_growing(0, 16 << 20, Some(32 << 20)).unwrap());
}

#[test]
fn a_growth_that_fails_after_accepting_gives_back_its_reservation() {
    let mut data = CutData::new(Some(64 << 20));
    assert!(data.memory_growing(0, 32 << 20, None).unwrap());
    data.memory_grow_failed(wasmtime::format_err!("no room"))
        .unwrap();
    assert!(data.memory_growing(0, 32 << 20, None).unwrap());
}
