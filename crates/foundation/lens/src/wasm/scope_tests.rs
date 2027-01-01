//! A WASM store reads each module's `shared_state` and `group` exports.

use futures::executor::block_on;

use super::*;
use crate::engine::tests::IDENTITY_PASSTHROUGH_WASM;
use crate::{pipeline_scope, Declared, SharedState};

/// How a test module exports `shared_state`.
enum Export {
    None,
    Returns(u8),
    TakesAnArgument,
    Global,
}

fn section(id: u8, content: Vec<u8>) -> Vec<u8> {
    let mut out = vec![id, u8::try_from(content.len()).unwrap()];
    out.extend(content);
    out
}

fn name(text: &str) -> Vec<u8> {
    let mut out = vec![u8::try_from(text.len()).unwrap()];
    out.extend(text.as_bytes());
    out
}

/// A module of up to two functions: `shared_state` as `export` says, and a
/// `group` when `group` is set. Values stay under 64, one LEB128 byte.
fn module(export: Export, group: bool) -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    // Type 0: () -> i32; type 1: (i32) -> i32.
    wasm.extend(section(
        1,
        vec![0x02, 0x60, 0x00, 0x01, 0x7f, 0x60, 0x01, 0x7f, 0x01, 0x7f],
    ));
    let (shared_type, shared_body, global) = match export {
        Export::None => (None, Vec::new(), None),
        Export::Returns(value) => (Some(0u8), vec![0x41, value, 0x0b], None),
        Export::TakesAnArgument => (Some(1), vec![0x20, 0x00, 0x0b], None),
        Export::Global => (None, Vec::new(), Some(1u8)),
    };
    let mut types = Vec::new();
    let mut bodies: Vec<Vec<u8>> = Vec::new();
    let mut exports: Vec<Vec<u8>> = Vec::new();
    if let Some(ty) = shared_type {
        exports.push([name("shared_state"), vec![0x00, types.len() as u8]].concat());
        types.push(ty);
        bodies.push(shared_body);
    }
    if group {
        exports.push([name("group"), vec![0x00, types.len() as u8]].concat());
        types.push(1);
        bodies.push(vec![0x20, 0x00, 0x0b]);
    }
    if !types.is_empty() {
        wasm.extend(section(3, [vec![types.len() as u8], types].concat()));
    }
    if let Some(value) = global {
        wasm.extend(section(6, vec![0x01, 0x7f, 0x00, 0x41, value, 0x0b]));
        exports.push([name("shared_state"), vec![0x03, 0x00]].concat());
    }
    wasm.extend(section(
        7,
        [vec![exports.len() as u8], exports.concat()].concat(),
    ));
    if !bodies.is_empty() {
        let code: Vec<u8> = bodies
            .iter()
            .flat_map(|body| [vec![body.len() as u8 + 1, 0x00], body.clone()].concat())
            .collect();
        wasm.extend(section(10, [vec![bodies.len() as u8], code].concat()));
    }
    wasm
}

fn scopes(modules: Vec<Vec<u8>>) -> (TransformId, Arc<[ModuleScope]>) {
    let store = WasmTransformStore::with_sandbox(Some(WasmSandboxConfig::restrictive())).unwrap();
    let config = LensConfig {
        source_collection_version_id: "v1".into(),
        destination_collection_version_id: "v2".into(),
        lenses: modules.into_iter().map(LensModule::from_bytes).collect(),
    };
    let id = block_on(store.add(config)).unwrap();
    let scopes = block_on(store.module_scopes(&id)).unwrap();
    (id, scopes)
}

#[test]
fn each_module_declares_what_its_export_returns() {
    let (_, read) = scopes(vec![
        module(Export::Returns(0), false),
        module(Export::Returns(1), false),
        module(Export::Returns(2), true),
        module(Export::Returns(7), false),
    ]);
    let declared: Vec<_> = read.iter().map(|scope| scope.declared).collect();
    assert_eq!(
        declared,
        [
            Declared::Value(0),
            Declared::Value(1),
            Declared::Value(2),
            Declared::Value(7)
        ]
    );
    let groups: Vec<_> = read.iter().map(|scope| scope.exports_group).collect();
    assert_eq!(groups, [false, false, true, false]);
}

#[test]
fn a_module_without_the_export_declares_nothing() {
    let (id, read) = scopes(vec![IDENTITY_PASSTHROUGH_WASM.to_vec()]);
    assert_eq!(&*read, [ModuleScope::UNDECLARED]);
    assert_eq!(pipeline_scope(&id, &read).unwrap().net, SharedState::All);
}

#[test]
fn an_export_that_is_not_a_function_to_i32_is_not_a_declaration() {
    let (_, read) = scopes(vec![
        module(Export::TakesAnArgument, false),
        module(Export::Global, false),
        module(Export::None, true),
    ]);
    let declared: Vec<_> = read.iter().map(|scope| scope.declared).collect();
    assert_eq!(
        declared,
        [
            Declared::NotAFunction,
            Declared::NotAFunction,
            Declared::Absent
        ]
    );
}

#[test]
fn the_declaration_is_read_before_set_param() {
    let mut with_params = LensModule::from_bytes(module(Export::Returns(1), false));
    with_params.arguments = Some(serde_json::json!({ "anything": true }));
    let store = WasmTransformStore::new().unwrap();
    let id = block_on(store.add(LensConfig::new("v1", "v2", with_params))).unwrap();
    // The module exports no `set_param`: a call would fail, the read does not.
    let read = block_on(store.module_scopes(&id)).unwrap();
    assert_eq!(read[0].declared, Declared::Value(1));
}

#[test]
fn an_unknown_lens_has_no_scopes() {
    let store = WasmTransformStore::new().unwrap();
    assert!(matches!(
        block_on(store.module_scopes(&TransformId::new("missing"))),
        Err(Error::TransformNotFound(_))
    ));
}

#[test]
fn a_declaration_waits_for_a_call_permit() {
    let mut sandbox = WasmSandboxConfig::restrictive();
    sandbox.max_concurrent_calls = Some(1);
    let store = WasmTransformStore::with_sandbox(Some(sandbox)).unwrap();
    let id = block_on(store.add(LensConfig::new(
        "v1",
        "v2",
        LensModule::from_bytes(module(Export::Returns(1), false)),
    )))
    .unwrap();
    let engine = store.engine.get().unwrap();
    let held = block_on(engine.permit(1));
    let mut read = Box::pin(store.module_scopes(&id));
    assert!(
        futures::FutureExt::now_or_never(read.as_mut()).is_none(),
        "the only permit is held: the declaration waits for it"
    );
    drop(held);
    assert_eq!(block_on(read).unwrap()[0].declared, Declared::Value(1));
}
