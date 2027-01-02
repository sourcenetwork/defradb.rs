//! What a module declares about its scope: its `shared_state` export, called
//! once in a fresh instance before `set_param`, and whether it exports
//! `group`.

use wasmtime::{ExternType, Module, ValType};

use super::channel::channel;
use super::{failure, store, CompiledModule};
use crate::engine::LensEngine;
use crate::{Declared, Error, ModuleScope, Result};

const SHARED_STATE: &str = "shared_state";
const GROUP: &str = "group";

/// Reads what `module` declares. Its parameters are never set, so the
/// declaration is fixed by its bytes.
pub(crate) async fn declare(engine: &LensEngine, module: &CompiledModule) -> Result<ModuleScope> {
    let wasm = module.pre.module();
    let declared = match wasm.get_export(SHARED_STATE) {
        None => Declared::Absent,
        Some(ExternType::Func(ty)) if returns_one_i32(&ty) => {
            Declared::Value(call_shared_state(engine, module).await?)
        }
        Some(_) => Declared::NotAFunction,
    };
    Ok(ModuleScope {
        declared,
        exports_group: exports_func(wasm, GROUP),
    })
}

/// A function that takes no arguments and returns one `i32`.
fn returns_one_i32(ty: &wasmtime::FuncType) -> bool {
    let mut results = ty.results();
    ty.params().len() == 0
        && matches!(results.next(), Some(ValType::I32))
        && results.next().is_none()
}

fn exports_func(wasm: &Module, name: &str) -> bool {
    matches!(wasm.get_export(name), Some(ExternType::Func(_)))
}

/// Calls `shared_state` in an instance of its own, under the sandbox's
/// limits, with no input and no parameters.
async fn call_shared_state(engine: &LensEngine, module: &CompiledModule) -> Result<i32> {
    engine.ticking()?;
    let (_closed, input) = channel();
    let mut store = store(engine, input)?;
    let instance = module
        .pre
        .instantiate_async(&mut store)
        .await
        .map_err(|e| failure("failed to instantiate", e))?;
    let shared_state = instance
        .get_typed_func::<(), i32>(&mut store, SHARED_STATE)
        .map_err(|e| Error::WasmExecution(format!("{SHARED_STATE} func not found: {e}")))?;
    shared_state
        .call_async(&mut store, ())
        .await
        .map_err(|e| failure("shared_state call failed", e))
}
