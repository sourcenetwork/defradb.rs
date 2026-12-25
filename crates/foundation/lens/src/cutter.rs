//! A WASM module run as a `@chunk` cutter: compiled once on the lens engine, one
//! sandboxed call per input, under the lens limits.

use sha2::{Digest, Sha256};
use wasmtime::{
    ExternType, Instance, Memory, Module, ResourceLimiter, Store, StoreLimits, StoreLimitsBuilder,
    Trap, TypedFunc, ValType,
};

use crate::engine::{LensEngine, ThreadTicks};
use crate::{Error, Result, WasmSandboxConfig};

const JSON: i8 = 1;
const HEADER: usize = 5;

/// The lens engine as the runtime of `@chunk` cutter modules: the one engine a
/// database runs its lenses and its cutters on, under the same sandbox.
#[derive(Clone)]
pub struct CutterRuntime {
    engine: LensEngine,
}

impl CutterRuntime {
    /// A runtime under [`WasmSandboxConfig::restrictive`]: 64 MiB, fuel and an
    /// epoch deadline per cut.
    pub fn new() -> Result<Self> {
        Self::with_sandbox(Some(WasmSandboxConfig::restrictive()))
    }

    /// A runtime under `sandbox`, or unbounded when it is `None`.
    pub fn with_sandbox(sandbox: Option<WasmSandboxConfig>) -> Result<Self> {
        Ok(Self {
            engine: LensEngine::deterministic(sandbox, &ThreadTicks)?,
        })
    }

    /// Compiles a cutter module. Its hash is the identity a definition records,
    /// so a module is refused when it does not export what every cut needs.
    pub fn compile(&self, bytes: &[u8]) -> Result<CompiledCutter> {
        let module = Module::new(self.engine.engine(), bytes)
            .map_err(|e| Error::WasmLoad(format!("failed to compile the cutter module: {e}")))?;
        if let Some(import) = module.imports().next() {
            return Err(Error::InvalidConfig(format!(
                "a @chunk cutter module must import nothing, but it imports '{}::{}'",
                import.module(),
                import.name()
            )));
        }
        for name in ["memory", "alloc", "cut"] {
            let Some(export) = module.get_export(name) else {
                return Err(Error::InvalidConfig(format!(
                    "a @chunk cutter module must export 'memory', 'alloc' and 'cut', but it exports no '{name}'"
                )));
            };
            let shape = match name {
                "memory" => match export {
                    ExternType::Memory(memory) if !memory.is_64() && !memory.is_shared() => {
                        continue;
                    }
                    ExternType::Memory(memory) if memory.is_64() => "a 64-bit memory",
                    ExternType::Memory(_) => "a shared memory",
                    other => plain(&other),
                },
                _ => match export {
                    ExternType::Func(func)
                        if func.params().len() == 1
                            && func
                                .params()
                                .next()
                                .is_some_and(|t| matches!(t, ValType::I32))
                            && func.results().len() == 1
                            && func
                                .results()
                                .next()
                                .is_some_and(|t| matches!(t, ValType::I32)) =>
                    {
                        continue;
                    }
                    ExternType::Func(_) => "a function of another shape",
                    other => plain(&other),
                },
            };
            let what = if name == "memory" {
                "a 32-bit memory"
            } else {
                "a function from i32 to i32"
            };
            return Err(Error::InvalidConfig(format!(
                "a @chunk cutter module's export '{name}' must be {what}, but it is {shape}"
            )));
        }
        Ok(CompiledCutter {
            hash: hex::encode(Sha256::digest(bytes)),
            module,
            engine: self.engine.clone(),
        })
    }
}

/// A cutter module compiled on the lens engine, and the SHA-256 of its bytes.
#[derive(Clone)]
pub struct CompiledCutter {
    module: Module,
    hash: String,
    engine: LensEngine,
}

impl std::fmt::Debug for CompiledCutter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledCutter")
            .field("hash", &self.hash)
            .finish_non_exhaustive()
    }
}

impl CompiledCutter {
    /// Hex SHA-256 of the module's bytes: the cutter's content hash, which a
    /// definition carries so a peer knows it cuts with the same module.
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// Writes `input` as the record a module reads, cuts it, and returns the JSON answered.
    pub fn cut(&self, input: &[u8]) -> Result<Vec<u8>> {
        let sandbox = self.engine.sandbox();
        let budget = sandbox.and_then(|sb| sb.max_memory_bytes);
        self.engine.ticking()?;
        let mut store = Store::new(self.engine.engine(), CutData::new(budget));
        store.limiter(|data| data);
        if let Some(fuel) = sandbox.and_then(|sb| sb.fuel_budget) {
            store
                .set_fuel(fuel)
                .map_err(|e| failure("failed to set the cut's fuel", e))?;
        }
        if let Some(ticks) = sandbox.and_then(|sb| sb.epoch_deadline_ticks) {
            store.set_epoch_deadline(ticks);
        }
        let instance = Instance::new(&mut store, &self.module, &[])
            .map_err(|e| failure("failed to start the cutter module", e))?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or_else(|| Error::InvalidConfig("a cutter module exports no 'memory'".into()))?;
        let alloc = typed(&instance, &mut store, "alloc")?;
        let cut = typed(&instance, &mut store, "cut")?;
        let at = write(&memory, &mut store, &alloc, input)?;
        let out = cut
            .call(&mut store, at)
            .map_err(|e| failure("the cutter module failed", e))?;
        read(&memory, &store, out)
    }
}

/// What a cut's store holds: the sandbox's memory budget, shared by every
/// memory the module grows.
struct CutData {
    limits: StoreLimits,
    budget: Option<usize>,
    used: usize,
    /// The delta the last accepted growth reserved, given back if it fails.
    reserved: usize,
}

impl CutData {
    /// A cut under `budget` bytes across all its memories, or unbounded.
    fn new(budget: Option<usize>) -> Self {
        Self {
            limits: StoreLimitsBuilder::new().build(),
            budget,
            used: 0,
            reserved: 0,
        }
    }
}

impl ResourceLimiter for CutData {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.reserved = 0;
        let delta = desired.saturating_sub(current);
        if let Some(max) = self.budget {
            // Initial memories report current 0, so the deltas sum one budget.
            if self.used.saturating_add(delta) > max {
                return Ok(false);
            }
        }
        if !self.limits.memory_growing(current, desired, maximum)? {
            return Ok(false);
        }
        if self.budget.is_some() {
            self.used = self.used.saturating_add(delta);
            self.reserved = delta;
        }
        Ok(true)
    }

    fn memory_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        self.used = self.used.saturating_sub(self.reserved);
        self.reserved = 0;
        self.limits.memory_grow_failed(error)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.limits.table_growing(current, desired, maximum)
    }

    fn table_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        self.limits.table_grow_failed(error)
    }
}

/// A plain word for an export of the wrong kind.
fn plain(export: &ExternType) -> &'static str {
    match export {
        ExternType::Func(_) => "a function",
        ExternType::Global(_) => "a global",
        ExternType::Table(_) => "a table",
        ExternType::Memory(_) => "a memory",
        ExternType::Tag(_) => "a tag",
    }
}

/// One of the functions a cut calls, by name.
fn typed(
    instance: &Instance,
    store: &mut Store<CutData>,
    name: &str,
) -> Result<TypedFunc<i32, i32>> {
    instance
        .get_typed_func(store, name)
        .map_err(|e| Error::InvalidConfig(format!("a cutter module's '{name}' is unusable: {e}")))
}

/// Writes `input` into memory `alloc` makes room for, and returns its address.
fn write(
    memory: &Memory,
    store: &mut Store<CutData>,
    alloc: &TypedFunc<i32, i32>,
    input: &[u8],
) -> Result<i32> {
    let size = HEADER + input.len();
    let too_large = || Error::InvalidConfig("a text is too large for a cutter module".into());
    let len = u32::try_from(input.len()).map_err(|_| too_large())?;
    let offset = alloc
        .call(&mut *store, i32::try_from(size).map_err(|_| too_large())?)
        .map_err(|e| failure("the cutter module failed to allocate for its input", e))?;
    let at = address(offset);
    let fits = |memory: &Memory, store: &Store<CutData>| {
        at.checked_add(size)
            .is_some_and(|end| end <= memory.data_size(store))
    };
    if !fits(memory, store) {
        return Err(Error::InvalidConfig(
            "a cutter module allocated less room than its input needs".into(),
        ));
    }
    let writes = [
        (at, JSON.to_le_bytes().to_vec()),
        (at + 1, len.to_le_bytes().to_vec()),
        (at + HEADER, input.to_vec()),
    ];
    for (offset, bytes) in writes {
        if bytes.is_empty() {
            continue;
        }
        memory.write(&mut *store, offset, &bytes).map_err(|e| {
            Error::WasmExecution(format!("failed to write a cutter module's input: {e}"))
        })?;
    }
    Ok(offset)
}

/// The JSON payload of the record `cut` returned at `at`. Its length is checked
/// against the module's memory before the host allocates for it.
fn read(memory: &Memory, store: &Store<CutData>, offset: i32) -> Result<Vec<u8>> {
    let at = address(offset);
    let mut type_id = [0u8; 1];
    memory
        .read(store, at, &mut type_id)
        .map_err(|e| Error::WasmExecution(format!("failed to read a cut's record: {e}")))?;
    let mut len = [0u8; 4];
    memory
        .read(store, at + 1, &mut len)
        .map_err(|e| Error::WasmExecution(format!("failed to read a cut's record: {e}")))?;
    let len = u32::from_le_bytes(len) as usize;
    let start = at + HEADER;
    if start.saturating_add(len) > memory.data_size(store) {
        return Err(Error::WasmExecution(
            "the cutter module returned a record past the end of its memory".into(),
        ));
    }
    let mut payload = vec![0u8; len];
    memory
        .read(store, start, &mut payload)
        .map_err(|e| Error::WasmExecution(format!("failed to read a cut's record: {e}")))?;
    match i8::from_le_bytes(type_id) {
        JSON => Ok(payload),
        negative if negative < 0 => Err(Error::WasmExecution(format!(
            "the cutter module refused the cut: {}",
            String::from_utf8_lossy(&payload)
        ))),
        other => Err(Error::WasmExecution(format!(
            "the cutter module returned an unexpected record type {other}"
        ))),
    }
}

/// A module address: an `i32` holding an unsigned 32-bit offset.
fn address(offset: i32) -> usize {
    offset as u32 as usize
}

/// A wasmtime failure as a lens error: a cut past its ticks or its fuel gets an
/// error of its own, anything else names what failed.
fn failure(context: &str, error: wasmtime::Error) -> Error {
    match error.downcast_ref::<Trap>() {
        Some(Trap::Interrupt) => Error::CutTimeLimit,
        Some(Trap::OutOfFuel) => Error::CutFuelLimit,
        _ => Error::WasmExecution(format!("{context}: {error}")),
    }
}

#[cfg(test)]
#[path = "cutter/tests.rs"]
mod tests;
