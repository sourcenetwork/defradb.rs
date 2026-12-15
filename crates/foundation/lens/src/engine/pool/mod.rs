//! Bounded private allocator arenas, never shared by simultaneously executing calls.

mod eligibility;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use regolith::sync::{Atom, OwnedSemaphorePermit};
use wasmtime::{Engine, InstanceAllocationStrategy, InstancePre, Module, PoolingAllocationConfig};

use super::call::{self, CallData, Pipeline};
use super::sandbox::WasmSandboxConfig;
use crate::LensModule;

const MAX_POOLS: usize = 64;
const MAX_MEMORY: usize = 64 * 1024 * 1024;
const TABLE_ELEMENTS: usize = 20_000;
pub(super) type PoolClocks = Arc<Atom<Vec<Weak<PoolModule>>>>;

#[derive(Clone)]
pub(crate) struct PoolManager {
    limit: usize,
    used: Arc<AtomicUsize>,
    sandbox: WasmSandboxConfig,
    clocks: PoolClocks,
}

impl PoolManager {
    pub(super) fn new(sandbox: Option<&WasmSandboxConfig>, clocks: PoolClocks) -> Option<Self> {
        let sandbox = sandbox?;
        let memory = sandbox.max_memory_bytes?;
        if memory == 0 || memory > MAX_MEMORY {
            return None;
        }
        Some(Self {
            limit: sandbox.max_concurrent_calls?.min(MAX_POOLS),
            used: Arc::new(AtomicUsize::new(0)),
            sandbox: sandbox.clone(),
            clocks,
        })
    }

    pub(crate) fn prepare(&self, lenses: &[LensModule]) -> Option<Vec<Arc<PoolModule>>> {
        if lenses.is_empty() || lenses.len() > self.limit {
            return None;
        }
        lenses
            .iter()
            .map(|lens| {
                // Path precedence must not let analysis inspect different bytes from
                // the primary compilation, including dual-source registrations.
                if lens.path.is_some() {
                    return None;
                }
                self.prepare_bytes(lens.module.as_deref()?)
            })
            .collect()
    }

    pub(super) fn prepare_bytes(&self, bytes: &[u8]) -> Option<Arc<PoolModule>> {
        let used = self.used.load(Ordering::Relaxed);
        if used >= self.limit
            || self
                .used
                .compare_exchange(used, used + 1, Ordering::AcqRel, Ordering::Relaxed)
                .is_err()
        {
            return None;
        }
        let quota = Quota(Arc::clone(&self.used));
        if !eligibility::eligible(bytes, TABLE_ELEMENTS as u64) {
            return None;
        }
        let mut pool = PoolingAllocationConfig::default();
        let memory = self.sandbox.max_memory_bytes?;
        pool.total_core_instances(1)
            .total_memories(1)
            .total_tables(1)
            .total_stacks(2)
            .max_memories_per_module(1)
            .max_tables_per_module(1)
            .table_elements(TABLE_ELEMENTS)
            .max_memory_size(memory)
            .decommit_batch_size(1)
            .linear_memory_keep_resident(64 * 1024);
        let mut config = super::shared::engine_config(Some(&self.sandbox));
        config
            .memory_reservation(memory as u64)
            .memory_guard_size(64 * 1024)
            .allocation_strategy(InstanceAllocationStrategy::Pooling(pool));
        let engine = Engine::new(&config).ok()?;
        // Pool construction and compatibility validation execute no guest code.
        let module = Module::new(&engine, bytes).ok()?;
        let pre = call::linker(&engine).ok()?.instantiate_pre(&module).ok()?;
        let module = Arc::new(PoolModule {
            pre,
            engine,
            active: AtomicBool::new(false),
            _quota: quota,
        });
        self.clocks.rcu(|old| {
            let mut live: Vec<_> = old
                .iter()
                .filter(|weak| weak.strong_count() != 0)
                .cloned()
                .collect();
            live.push(Arc::downgrade(&module));
            live
        });
        Some(module)
    }
}

struct Quota(Arc<AtomicUsize>);

impl Drop for Quota {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

/// There is only one compiled module in this engine. A call holds the module
/// alive and exclusively owns all of its allocator activity, including cleanup.
/// Wasmtime 51.0.1's pooling index allocator locks during allocation, freeing and
/// module purging. Private ownership prevents those operations from contending;
/// the clock only increments the engine's atomic epoch.
pub(crate) struct PoolModule {
    pre: InstancePre<CallData>,
    engine: Engine,
    active: AtomicBool,
    // Released after the precompiled module and engine have been destroyed.
    _quota: Quota,
}

impl PoolModule {
    pub(crate) fn engine(&self) -> &Engine {
        &self.engine
    }
    pub(crate) fn pre(&self) -> &InstancePre<CallData> {
        &self.pre
    }
    pub(super) fn tick(&self) {
        self.engine.increment_epoch();
    }
}

/// Retains all private engines until their stores are gone. No allocation,
/// waiting, or retry is needed to claim a one-module pipeline.
pub(crate) struct PoolLeases {
    pipeline: Pipeline,
    claimed: usize,
}

impl PoolLeases {
    pub(crate) fn claim(
        pipeline: &Pipeline,
        permit: Option<&OwnedSemaphorePermit>,
    ) -> Option<Self> {
        if pipeline.is_empty() || permit?.count() < pipeline.len() {
            return None;
        }
        let first = pipeline[0].pooled.as_ref()?;
        first
            .active
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        let mut leases = Self {
            pipeline: Arc::clone(pipeline),
            claimed: 1,
        };
        for module in &pipeline[1..] {
            module
                .pooled
                .as_ref()?
                .active
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .ok()?;
            leases.claimed += 1;
        }
        Some(leases)
    }
}

impl Drop for PoolLeases {
    fn drop(&mut self) {
        for module in &self.pipeline[..self.claimed] {
            if let Some(pool) = &module.pooled {
                pool.active.store(false, Ordering::Release);
            }
        }
    }
}
