//! The cutters this node registered: the modules a `@chunk` definition's name and
//! version resolve to, run on the lens engine.

use std::sync::Arc;

use chunk_split::split::{ChunkConfig, CutModule, Cutters, ModuleCutter};
use lens::CutterRegistry;
use regolith::sync::OnceCell;

use crate::error::{Error, Result};

#[cfg(feature = "wasmtime-runtime")]
use lens::{CutterRuntime, RegisteredCutter};

/// The cutters a node holds, and the engine they run on: built by the first
/// registration, so a node that registers none never starts wasmtime.
#[derive(Clone, Default)]
pub struct NodeCutters {
    cutters: Cutters,
    registry: CutterRegistry,
    #[cfg(feature = "wasmtime-runtime")]
    runtime: Arc<OnceCell<CutterRuntime>>,
}

impl std::fmt::Debug for NodeCutters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeCutters")
            .field("registered", &self.registered())
            .finish()
    }
}

impl NodeCutters {
    /// A node whose cutters are `cutters`, which the modules registered here
    /// later join.
    pub fn new(cutters: Cutters) -> Self {
        Self {
            cutters,
            ..Self::default()
        }
    }

    /// The cutters every holder of this node's database and query engine cuts
    /// with, which includes the modules registered here later.
    pub fn cutters(&self) -> &Cutters {
        &self.cutters
    }

    /// Registers `bytes` and returns the hex SHA-256 a definition records;
    /// other bytes under a name and version already held are refused.
    #[cfg(feature = "wasmtime-runtime")]
    pub fn register(&self, name: &str, version: u32, bytes: &[u8]) -> Result<String> {
        self.cutters
            .ensure_module_name(name)
            .map_err(|source| cutter_name_error(name, source))?;
        let runtime = match self.runtime.get() {
            Some(runtime) => runtime.clone(),
            None => {
                let built = CutterRuntime::new().map_err(|source| cutter_error(name, source))?;
                let _ = self.runtime.set(built);
                self.runtime
                    .get()
                    .ok_or_else(|| cutter_error(name, lens::Error::RuntimeUnavailable))?
                    .clone()
            }
        };
        let hash = self
            .registry
            .register(&runtime, name, version, bytes)
            .map_err(|source| cutter_error(name, source))?;
        let registered = self
            .registry
            .get(name, version)
            .ok_or_else(|| cutter_error(name, lens::Error::RuntimeUnavailable))?;
        let held = hash.clone();
        self.cutters
            .register_module(
                name,
                version,
                move |held_name: &'static str, config: ChunkConfig| {
                    ModuleCutter::new(
                        held_name,
                        version,
                        config,
                        held.clone(),
                        ModuleOf(registered.clone()),
                    )
                },
            )
            .map_err(|source| cutter_name_error(name, source))?;
        Ok(hash)
    }

    /// Registers nothing, because this build has no runtime to run a module on.
    #[cfg(not(feature = "wasmtime-runtime"))]
    pub fn register(&self, name: &str, _version: u32, _bytes: &[u8]) -> Result<String> {
        Err(cutter_error(name, lens::Error::RuntimeUnavailable))
    }

    /// The hash a definition records for the module held under `name` and
    /// `version`, if this node holds one.
    pub fn hash(&self, name: &str, version: u32) -> Option<String> {
        self.registry
            .get(name, version)
            .map(|cutter| cutter.hash().to_string())
    }

    /// Every cutter this node registered, as `'name' version n`, in order.
    pub fn registered(&self) -> Vec<String> {
        self.registry
            .list()
            .iter()
            .map(|cutter| cutter.id().to_string())
            .collect()
    }
}

/// A registered cutter module, as the cut a [`ModuleCutter`] runs.
#[cfg(feature = "wasmtime-runtime")]
struct ModuleOf(Arc<RegisteredCutter>);

#[cfg(feature = "wasmtime-runtime")]
impl CutModule for ModuleOf {
    fn run(&self, request: &[u8]) -> chunk_split::Result<Vec<u8>> {
        self.0
            .compiled()
            .cut(request)
            .map_err(|error| chunk_split::Error::ModuleRefused {
                reason: error.to_string(),
            })
    }
}

/// A module this build cannot run, which registration refuses.
#[cfg(not(feature = "wasmtime-runtime"))]
struct ModuleOf(Arc<lens::RegisteredCutter>);

#[cfg(not(feature = "wasmtime-runtime"))]
impl CutModule for ModuleOf {
    fn run(&self, _request: &[u8]) -> chunk_split::Result<Vec<u8>> {
        Err(chunk_split::Error::ModuleRefused {
            reason: lens::Error::RuntimeUnavailable.to_string(),
        })
    }
}

/// A registration this node refused, named as the definition writes the cutter.
fn cutter_name_error(name: &str, source: chunk_split::Error) -> Error {
    Error::CutterName {
        name: name.to_string(),
        source,
    }
}

fn cutter_error(name: &str, source: lens::Error) -> Error {
    Error::Cutter {
        name: name.to_string(),
        source: Box::new(source),
    }
}
