//! An on-demand Wasmtime engine with optional private pools, one sandbox,
//! call permits and epoch source, shared by its clones.

use std::sync::Arc;

use futures::Stream;
use regolith::sync::{Atom, OwnedSemaphorePermit, Semaphore};
use serde::Serialize;
use wasmtime::{Config, Engine, InstancePre, Linker, Module};

use super::call::{self, CallData, CallStream, Pipeline};
use super::clock::{EpochTick, TickSource, Ticking};
use super::pool::{PoolManager, PoolModule};
use super::sandbox::WasmSandboxConfig;
use crate::{Error, Result};

/// A primary Wasmtime engine and optional private pooled backends. Each backend
/// links its modules at registration, never per call. Clones share the sandbox,
/// call permits and one epoch source; ticks stop when the last clone is dropped.
///
/// The engine is built with fuel and epoch interruption as the sandbox asks,
/// and with wasmtime's `async` support, so a call runs on a fiber its caller
/// polls. wasmtime is built without parallel compilation, so it starts no
/// thread of its own.
#[derive(Clone)]
pub(crate) struct LensEngine {
    engine: Engine,
    sandbox: Option<WasmSandboxConfig>,
    linker: Arc<Linker<CallData>>,
    calls: Option<Calls>,
    /// The ticks run while any clone holds them.
    ticks: Option<Arc<dyn Ticking>>,
    pools: Option<PoolManager>,
}

/// The permits of calls run to completion, and how many there are.
#[derive(Clone)]
struct Calls {
    permits: Arc<Semaphore>,
    max: usize,
}

/// The settings every wasmtime engine of the process is built with: wasmtime
/// sets up its trap handlers once per process, from the first engine, and
/// every later engine must agree with it.
pub(super) fn base_config() -> Config {
    // Only macOS has a setting to change.
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut config = Config::new();
    #[cfg(target_os = "macos")]
    {
        // Fork-capable embedders can crash when Wasmtime's Mach-port
        // exception handler is initialized before spawning child processes.
        config.macos_use_mach_ports(false);
    }
    config
}

pub(super) fn engine_config(sandbox: Option<&WasmSandboxConfig>) -> Config {
    let mut config = base_config();
    if let Some(sb) = sandbox {
        config.consume_fuel(sb.fuel_budget.is_some());
        config.epoch_interruption(sb.epoch_deadline_ticks.is_some());
    }
    config
}

impl LensEngine {
    /// Build an engine whose epoch `ticks` advances. Without a sandbox, calls
    /// run without limits and nothing ticks.
    pub(crate) fn new(sandbox: Option<WasmSandboxConfig>, ticks: &dyn TickSource) -> Result<Self> {
        if let Some(ref sb) = sandbox {
            sb.validate()?;
        }
        let config = engine_config(sandbox.as_ref());
        let engine = Engine::new(&config)
            .map_err(|e| Error::WasmLoad(format!("failed to create WASM engine: {}", e)))?;
        let clocks = Arc::new(Atom::new(Vec::new()));
        let pools = PoolManager::new(sandbox.as_ref(), Arc::clone(&clocks));
        let ticks = match sandbox.as_ref().and_then(WasmSandboxConfig::tick_period) {
            Some(period) => Some(Arc::from(
                ticks.start(EpochTick::new(engine.clone(), clocks), period)?,
            )),
            None => None,
        };
        let calls = sandbox
            .as_ref()
            .and_then(|sb| sb.max_concurrent_calls)
            .map(|max| Calls {
                permits: Arc::new(Semaphore::new(max)),
                max,
            });
        let linker = Arc::new(call::linker(&engine)?);

        Ok(Self {
            engine,
            sandbox,
            linker,
            calls,
            ticks,
            pools,
        })
    }

    /// The wasmtime engine, to compile modules on.
    pub(crate) fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The limits every call runs under.
    pub(crate) fn sandbox(&self) -> Option<&WasmSandboxConfig> {
        self.sandbox.as_ref()
    }

    /// Links `module` against the engine's linker, once, when it is
    /// registered: every call instantiates from what this returns.
    pub(crate) fn prepare(&self, module: &Module) -> Result<InstancePre<CallData>> {
        self.linker
            .instantiate_pre(module)
            .map_err(|e| Error::WasmLoad(format!("failed to link WASM module: {}", e)))
    }

    pub(crate) fn prepare_pooled(
        &self,
        lenses: &[crate::LensModule],
    ) -> Option<Vec<Arc<PoolModule>>> {
        self.pools.as_ref()?.prepare(lenses)
    }

    /// Waits for the permits of a call run to completion over a pipeline of
    /// `modules` modules: one per module, taken all at once, so no call holds
    /// some while it waits for the rest. A pipeline longer than the bound
    /// takes every permit and runs alone. `None` when calls are unbounded.
    pub(crate) async fn permit(&self, modules: usize) -> Option<OwnedSemaphorePermit> {
        let calls = self.calls.as_ref()?;
        Some(
            calls
                .permits
                .acquire_owned(modules.clamp(1, calls.max))
                .await,
        )
    }

    /// Starts a call of `pipeline` over `input`, backwards when `inverse`,
    /// holding `permit` until it ends.
    pub(crate) fn call<S>(
        &self,
        pipeline: Pipeline,
        input: S,
        inverse: bool,
        permit: Option<OwnedSemaphorePermit>,
    ) -> CallStream
    where
        S: Stream + Send + 'static,
        S::Item: Serialize + Send,
    {
        call::start(self, pipeline, input, inverse, permit)
    }

    /// Starts the ticks a call needs, where they start on demand.
    pub(crate) fn ticking(&self) -> Result<()> {
        self.ticks.as_ref().map_or(Ok(()), |ticks| ticks.calling())
    }

    /// A handle that shows whether the ticks still run, for tests of their
    /// lifetime.
    #[cfg(test)]
    pub(crate) fn ticks_handle(&self) -> Option<std::sync::Weak<dyn Ticking>> {
        self.ticks.as_ref().map(Arc::downgrade)
    }
}

#[cfg(test)]
mod tests {
    use crate::engine::{LensEngine, ThreadTicks, WasmSandboxConfig};

    #[test]
    fn a_sandbox_keeps_the_primary_allocator_compatible() {
        let engine = LensEngine::new(Some(WasmSandboxConfig::restrictive()), &ThreadTicks).unwrap();
        assert!(engine.engine().pooling_allocator_metrics().is_none());
        assert!(engine.pools.is_some());
    }

    #[test]
    #[ignore = "manual instance allocation measurement"]
    fn measure_instance_cost() {
        use std::time::Instant;
        use wasmtime::{
            Engine, InstanceAllocationStrategy, Linker, Module, PoolingAllocationConfig, Store,
        };

        const ITERATIONS: usize = 10_000;
        // `(module (table 1 funcref) (memory 1))`: an instance with the state
        // every lens module carries, rather than an empty module.
        const MODULE: &[u8] = &[
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x04, 0x04, 0x01, 0x70, 0x00, 0x01,
            0x05, 0x03, 0x01, 0x00, 0x01,
        ];

        for pooled in [false, true] {
            let mut config = super::base_config();
            if pooled {
                let mut pool = PoolingAllocationConfig::default();
                pool.total_core_instances(32)
                    .total_memories(32)
                    .total_tables(32)
                    .total_stacks(32)
                    .max_memory_size(64 * 1024 * 1024);
                config.allocation_strategy(InstanceAllocationStrategy::Pooling(pool));
            }
            let engine = Engine::new(&config).unwrap();
            let module = Module::new(&engine, MODULE).unwrap();
            let pre = Linker::new(&engine).instantiate_pre(&module).unwrap();
            for _ in 0..100 {
                let mut store = Store::new(&engine, ());
                pre.instantiate(&mut store).unwrap();
            }
            let started = Instant::now();
            for _ in 0..ITERATIONS {
                let mut store = Store::new(&engine, ());
                pre.instantiate(&mut store).unwrap();
            }
            println!(
                "{}: {:.3} us/instance",
                if pooled { "pooled" } else { "on-demand" },
                started.elapsed().as_secs_f64() * 1_000_000.0 / ITERATIONS as f64
            );
        }
    }
}
