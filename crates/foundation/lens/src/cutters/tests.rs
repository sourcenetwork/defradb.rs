//! `defra.chunk.cutter.module`: a node registers a cutter's module, and holds
//! one module under a name and version.

use super::{module_hash, CutterId, CutterRegistry};
use crate::{CompiledCutter, CutterRuntime, Error};

/// Passes a record back unchanged: a module a registry can hold.
const PASSTHROUGH_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f,
    0x03, 0x03, 0x02, 0x00, 0x00, 0x05, 0x03, 0x01, 0x00, 0x01, 0x07, 0x18, 0x03, 0x06, 0x6d, 0x65,
    0x6d, 0x6f, 0x72, 0x79, 0x02, 0x00, 0x05, 0x61, 0x6c, 0x6c, 0x6f, 0x63, 0x00, 0x00, 0x03, 0x63,
    0x75, 0x74, 0x00, 0x01, 0x0a, 0x0c, 0x02, 0x05, 0x00, 0x41, 0x80, 0x08, 0x0b, 0x04, 0x00, 0x20,
    0x00, 0x0b,
];

/// The passthrough shape without a `cut` export, so nothing can cut with it.
const NO_CUT_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f,
    0x03, 0x02, 0x01, 0x00, 0x05, 0x03, 0x01, 0x00, 0x01, 0x07, 0x12, 0x02, 0x06, 0x6d, 0x65, 0x6d,
    0x6f, 0x72, 0x79, 0x02, 0x00, 0x05, 0x61, 0x6c, 0x6c, 0x6f, 0x63, 0x00, 0x00, 0x0a, 0x07, 0x01,
    0x05, 0x00, 0x41, 0x80, 0x08, 0x0b,
];

fn runtime() -> CutterRuntime {
    CutterRuntime::new().expect("a cutter runtime")
}

#[test]
fn a_registered_module_is_held_under_its_name_and_version_with_the_hash_of_its_bytes() {
    let registry = CutterRegistry::new();
    let hash = registry
        .register(&runtime(), "scenes", 1, PASSTHROUGH_WASM)
        .expect("a registered cutter");
    assert_eq!(hash, module_hash(PASSTHROUGH_WASM));
    let held = registry.get("scenes", 1).expect("the registered cutter");
    assert_eq!(held.id(), &CutterId::new("scenes", 1));
    assert_eq!(held.hash(), hash);
    assert_eq!(held.bytes(), PASSTHROUGH_WASM);
    assert_eq!(held.compiled().hash(), hash);
}

#[test]
fn a_registered_cutter_is_listed_and_a_version_of_it_is_another_cutter() {
    let registry = CutterRegistry::new();
    assert!(registry.is_empty());
    registry
        .register(&runtime(), "scenes", 1, PASSTHROUGH_WASM)
        .expect("a first version");
    registry
        .register(&runtime(), "scenes", 2, PASSTHROUGH_WASM)
        .expect("a second version");
    let listed: Vec<String> = registry
        .list()
        .iter()
        .map(|cutter| cutter.id().to_string())
        .collect();
    assert_eq!(listed, ["'scenes' version 1", "'scenes' version 2"]);
    assert!(registry.get("scenes", 3).is_none());
    assert!(registry.get("chapters", 1).is_none());
}

#[test]
fn registering_the_same_bytes_again_is_no_change() {
    let registry = CutterRegistry::new();
    let first = registry
        .register(&runtime(), "scenes", 1, PASSTHROUGH_WASM)
        .expect("a registered cutter");
    let again = registry
        .register(&runtime(), "scenes", 1, PASSTHROUGH_WASM)
        .expect("the same module again");
    assert_eq!(first, again);
    assert_eq!(registry.list().len(), 1);
}

#[test]
fn another_module_under_a_taken_name_and_version_is_refused_with_both_hashes() {
    let registry = CutterRegistry::new();
    let held = registry
        .register(&runtime(), "scenes", 1, PASSTHROUGH_WASM)
        .expect("a registered cutter");
    let error = registry
        .register(&runtime(), "scenes", 1, NO_CUT_WASM)
        .expect_err("another module under the same identity");
    let Error::CutterConflict {
        id,
        held: named,
        given,
    } = &error
    else {
        panic!("expected a conflict, got {error}");
    };
    assert_eq!(id, "'scenes' version 1");
    assert_eq!(named, &held);
    assert_eq!(given, &module_hash(NO_CUT_WASM));
    assert_eq!(
        error.to_string(),
        format!(
            "@chunk cutter 'scenes' version 1 is already registered on this node with module {held}, so module {} cannot take its place. Register this cutter under another name or version, or remove the registered one",
            module_hash(NO_CUT_WASM)
        )
    );
    assert_eq!(
        registry.get("scenes", 1).expect("the held module").hash(),
        held
    );
}

#[test]
fn a_module_that_cannot_cut_is_refused_and_leaves_the_registry_empty() {
    let registry = CutterRegistry::new();
    let error = registry
        .register(&runtime(), "scenes", 1, NO_CUT_WASM)
        .expect_err("a module with no cut");
    assert!(
        error
            .to_string()
            .contains("must export 'memory', 'alloc' and 'cut'"),
        "{error}"
    );
    assert!(registry.get("scenes", 1).is_none());
    assert!(registry.is_empty());
}

/// The passthrough shape whose `cut` export is a memory, so it cannot cut.
fn cut_as_memory() -> Vec<u8> {
    let mut wasm = PASSTHROUGH_WASM.to_vec();
    let at = wasm
        .windows(6)
        .position(|w| w == [0x03, 0x63, 0x75, 0x74, 0x00, 0x01])
        .expect("the cut export of the passthrough module");
    wasm[at..at + 6].copy_from_slice(&[0x03, 0x63, 0x75, 0x74, 0x02, 0x00]);
    wasm
}

#[test]
fn a_refused_module_leaves_room_for_the_corrected_one() {
    let registry = CutterRegistry::new();
    let error = registry
        .register(&runtime(), "scenes", 1, &cut_as_memory())
        .expect_err("a module whose cut is a memory");
    assert!(error.to_string().contains("'cut'"), "{error}");
    registry
        .register(&runtime(), "scenes", 1, PASSTHROUGH_WASM)
        .expect("the corrected module under the same id");
    assert!(registry.get("scenes", 1).is_some());
}

#[test]
fn an_unnamed_cutter_is_refused() {
    let registry = CutterRegistry::new();
    let error = registry
        .register(&runtime(), "", 1, PASSTHROUGH_WASM)
        .expect_err("an unnamed cutter");
    assert!(error.to_string().contains("must have a name"), "{error}");
    assert!(registry.is_empty());
}

#[test]
fn a_cutter_is_reachable_by_its_id() {
    let registry = CutterRegistry::new();
    registry
        .register(&runtime(), "scenes", 7, PASSTHROUGH_WASM)
        .expect("a registered cutter");
    let by_id = registry
        .by_id(&CutterId::new("scenes", 7))
        .expect("the cutter its id names");
    assert_eq!(by_id.hash(), module_hash(PASSTHROUGH_WASM));
    assert!(registry.by_id(&CutterId::new("scenes", 1)).is_none());
}

/// The compiled module a registered cutter holds cuts as its module does.
#[test]
fn a_registered_module_cuts_and_its_hash_pins_the_bytes_it_cut_with() {
    let registry = CutterRegistry::new();
    let hash = registry
        .register(&runtime(), "scenes", 1, PASSTHROUGH_WASM)
        .expect("a registered cutter");
    let held = registry.get("scenes", 1).expect("the registered cutter");
    let cut = held.compiled().cut(b"One. Two.").expect("a cut");
    assert_eq!(cut, b"One. Two.".as_slice());
    let other: CompiledCutter = runtime()
        .compile(PASSTHROUGH_WASM)
        .expect("a compiled module");
    assert_eq!(other.hash(), hash);
}
