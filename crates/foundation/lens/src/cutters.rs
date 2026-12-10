//! The cutters a node registers: a `@chunk` definition's name and version, pinned
//! by the module's content hash.

use std::sync::Arc;

use rapidhash::fast::RandomState;
use sha2::{Digest, Sha256};

use crate::{Error, Result};

#[cfg(feature = "wasmtime-runtime")]
use crate::{CompiledCutter, CutterRuntime};

/// The name and version a definition writes for a cutter.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CutterId {
    /// The cutter's name, as `@chunk(cutter:)` writes it.
    pub name: String,
    /// The version of the cutter's rules.
    pub version: u32,
}

impl CutterId {
    /// The cutter `name` at `version` names.
    pub fn new(name: impl Into<String>, version: u32) -> Self {
        Self {
            name: name.into(),
            version,
        }
    }
}

impl std::fmt::Display for CutterId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "'{}' version {}", self.name, self.version)
    }
}

/// A cutter module a node registered, identified by the hash of its bytes.
#[derive(Clone)]
pub struct RegisteredCutter {
    id: CutterId,
    hash: String,
    bytes: Arc<[u8]>,
    #[cfg(feature = "wasmtime-runtime")]
    compiled: Arc<CompiledCutter>,
}

impl std::fmt::Debug for RegisteredCutter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredCutter")
            .field("id", &self.id)
            .field("hash", &self.hash)
            .finish_non_exhaustive()
    }
}

impl RegisteredCutter {
    /// The name and version the module is registered under.
    pub fn id(&self) -> &CutterId {
        &self.id
    }

    /// Hex SHA-256 of the module's bytes: what a definition records.
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// The module's bytes, so a peer can be checked against them.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The module, compiled on the lens engine.
    #[cfg(feature = "wasmtime-runtime")]
    pub fn compiled(&self) -> &CompiledCutter {
        &self.compiled
    }
}

/// Hex SHA-256 of a cutter module's bytes, the identity a definition records.
pub fn module_hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The cutters a node holds, by name and version; a cut takes no lock, a
/// registration waits only on another.
#[derive(Debug, Clone, Default)]
pub struct CutterRegistry {
    modules: Arc<regolith::sync::HopscotchMap<CutterId, Arc<RegisteredCutter>, RandomState>>,
}

impl CutterRegistry {
    /// An empty registry: only the built-in text cutter cuts until a module is
    /// registered.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `bytes` and returns the hash a definition records; another
    /// module under a name and version already held is refused.
    #[cfg(feature = "wasmtime-runtime")]
    pub fn register(
        &self,
        runtime: &CutterRuntime,
        name: &str,
        version: u32,
        bytes: &[u8],
    ) -> Result<String> {
        let id = CutterId::new(name, version);
        ensure_named(&id)?;
        let given = module_hash(bytes);
        if let Some(held) = self.modules.get(&id) {
            return held_matches(&id, &held.hash, given);
        }
        let compiled = Arc::new(runtime.compile(bytes)?);
        let hash = compiled.hash().to_string();
        let cutter = Arc::new(RegisteredCutter {
            id: id.clone(),
            hash: hash.clone(),
            bytes: Arc::from(bytes),
            compiled,
        });
        match self.modules.insert_if_absent(id.clone(), cutter) {
            None => Ok(hash),
            Some(held) => held_matches(&id, &held.hash, hash),
        }
    }

    /// Registers nothing, because this build has no runtime to run a module on.
    #[cfg(not(feature = "wasmtime-runtime"))]
    pub fn register(
        &self,
        _runtime: &(),
        name: &str,
        version: u32,
        _bytes: &[u8],
    ) -> Result<String> {
        ensure_named(&CutterId::new(name, version))?;
        Err(Error::RuntimeUnavailable)
    }

    /// The cutter `name` at `version`, if this node registered it.
    pub fn get(&self, name: &str, version: u32) -> Option<Arc<RegisteredCutter>> {
        self.modules.get(&CutterId::new(name, version))
    }

    /// The cutter `id` names, if this node registered it.
    pub fn by_id(&self, id: &CutterId) -> Option<Arc<RegisteredCutter>> {
        self.modules.get(id)
    }

    /// Every cutter this node registered, in name and version order.
    pub fn list(&self) -> Vec<Arc<RegisteredCutter>> {
        let mut cutters: Vec<Arc<RegisteredCutter>> = self
            .modules
            .iter()
            .map(|(_, cutter)| cutter.clone())
            .collect();
        cutters.sort_by(|left, right| left.id.cmp(&right.id));
        cutters
    }

    /// Whether any module is registered: a node with none cuts with `text` alone.
    pub fn is_empty(&self) -> bool {
        self.modules.is_empty()
    }
}

/// The hash to record for a module under `id`, or the refusal of a second
/// module under the identity a node already holds.
#[cfg(feature = "wasmtime-runtime")]
fn held_matches(id: &CutterId, held: &str, given: String) -> Result<String> {
    if held == given {
        return Ok(given);
    }
    Err(Error::CutterConflict {
        id: id.to_string(),
        held: held.to_string(),
        given,
    })
}

/// A cutter must be named, since a definition writes its name.
fn ensure_named(id: &CutterId) -> Result<()> {
    if id.name.is_empty() {
        return Err(Error::InvalidConfig(
            "a @chunk cutter must have a name; give it the name a field definition writes".into(),
        ));
    }
    Ok(())
}

#[cfg(all(test, feature = "wasmtime-runtime"))]
#[path = "cutters/tests.rs"]
mod tests;
