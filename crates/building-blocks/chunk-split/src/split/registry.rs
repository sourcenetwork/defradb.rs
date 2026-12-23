//! The cutters one node has: the built-in text one, those registered on its
//! builder, and the modules registered on the node while it runs.
//!
//! The set is built once, when the node is built, and every holder (the
//! database, the query engine) shares it by value through an `Arc`. The static
//! cutters are a plain map, written only while the node is built; the modules
//! go into a lock-free map, so a cut never waits on a registration.

use std::ops::Deref;
use std::sync::Arc;

use rapidhash::fast::RandomState;
use rapidhash::{HashMapExt, RapidHashMap};
use regolith::sync::HopscotchMap;

use super::{Chunk, ChunkConfig, Cutter, TextCutter, UnknownCutter, TEXT_CUTTER};

/// The module cutters one node holds under one name, by version.
type ModuleVersions = Arc<HopscotchMap<u32, Arc<Factory>, RandomState>>;

/// A cutter built from a field's settings.
type Factory = dyn Fn(ChunkConfig) -> Arc<dyn Cutter> + Send + Sync;

/// Builds the cutter a field's settings ask for.
pub trait BuildCutter<C>: Fn(ChunkConfig) -> C + Send + Sync + 'static {}

impl<B, C> BuildCutter<C> for B where B: Fn(ChunkConfig) -> C + Send + Sync + 'static {}

/// Builds the module cutter a registration names, from its name and a field's settings.
pub trait BuildModule<C>: Fn(&'static str, ChunkConfig) -> C + Send + Sync + 'static {}

impl<B, C> BuildModule<C> for B where B: Fn(&'static str, ChunkConfig) -> C + Send + Sync + 'static {}

/// Why a set of registrations cannot be the cutters of a node.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    #[error("the @chunk cutter '{name}' is registered twice")]
    Duplicate { name: &'static str },
    #[error("the @chunk cutter registered as '{registered}' reports the name '{reported}'")]
    NameMismatch {
        registered: &'static str,
        reported: &'static str,
    },
    #[error(
        "the @chunk cutter '{name}' cuts by version {reported}, not the version {recorded} its definition records"
    )]
    VersionMismatch {
        name: String,
        recorded: u32,
        reported: u32,
    },
    #[error("'{name}' is a built-in @chunk cutter, which no module can replace")]
    BuiltIn { name: String },
}

/// A way of cutting, ready to register on a node.
pub struct Registration {
    name: &'static str,
    build: Arc<Factory>,
}

impl Registration {
    /// Registers the cutters `build` makes under `name`, the name a field
    /// definition writes for them. A cutter that reports another name is
    /// refused by [`Cutters::new`].
    pub fn new<B, C>(name: &'static str, build: B) -> Self
    where
        B: BuildCutter<C>,
        C: Cutter + 'static,
    {
        Self {
            name,
            build: Arc::new(move |config| Arc::new(build(config))),
        }
    }
}

/// A cutter a [`Cutters`] resolved, by name and settings.
#[derive(Clone)]
pub struct Cut {
    cutter: Arc<dyn Cutter>,
}

impl std::fmt::Debug for Cut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cut")
            .field("name", &self.cutter.name())
            .field("version", &self.cutter.version())
            .finish()
    }
}

impl Deref for Cut {
    type Target = dyn Cutter;

    fn deref(&self) -> &Self::Target {
        &*self.cutter
    }
}

impl Cut {
    /// The chunks `source` cuts into.
    pub fn cut(&self, source: &str) -> crate::Result<Vec<Chunk>> {
        self.cutter.cut(source)
    }
}

/// The cutters of one node. Cloning shares the same set.
#[derive(Clone)]
pub struct Cutters {
    // A plain map rather than a `HopscotchMap`: it is built once and never
    // written again, so threads only ever read it through the shared `Arc`.
    cutters: Arc<RapidHashMap<&'static str, Arc<Factory>>>,
    // Modules registered while the node runs, by the name and version a
    // definition writes; lock-free so a cut never waits on a registration.
    modules: Arc<HopscotchMap<&'static str, ModuleVersions, RandomState>>,
}

impl std::fmt::Debug for Cutters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cutters")
            .field("cutters", &self.names().collect::<Vec<_>>())
            .finish()
    }
}

impl Default for Cutters {
    fn default() -> Self {
        let mut cutters: RapidHashMap<&'static str, Arc<Factory>> = RapidHashMap::new();
        cutters.insert(TEXT_CUTTER, text_factory());
        Self {
            cutters: Arc::new(cutters),
            modules: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
        }
    }
}

impl Cutters {
    /// The text cutter and `registrations`. A name registered twice, or a
    /// cutter reporting another name than it registered under, is refused.
    pub fn new<I>(registrations: I) -> crate::Result<Self>
    where
        I: IntoIterator<Item = Registration>,
    {
        let mut cutters: RapidHashMap<&'static str, Arc<Factory>> = RapidHashMap::new();
        cutters.insert(TEXT_CUTTER, text_factory());
        for registration in registrations {
            if cutters
                .insert(registration.name, registration.build)
                .is_some()
            {
                return Err(RegistryError::Duplicate {
                    name: registration.name,
                }
                .into());
            }
        }
        let cutters = Self {
            cutters: Arc::new(cutters),
            modules: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
        };
        for name in cutters.static_names() {
            let build = cutters
                .cutters
                .get(name)
                .expect("every name is a key of the map");
            let reported = build(probe()).name();
            if reported != name {
                return Err(RegistryError::NameMismatch {
                    registered: name,
                    reported,
                }
                .into());
            }
        }
        Ok(cutters)
    }

    /// Refuses a module name a built-in cutter already holds, so a field that
    /// records no module hash cannot be cut by a module.
    pub fn ensure_module_name(&self, name: &str) -> crate::Result<()> {
        if self.cutters.contains_key(name) {
            return Err(RegistryError::BuiltIn { name: name.into() }.into());
        }
        Ok(())
    }

    /// Registers a cutter module under `name` and `version`, for every holder
    /// of these cutters to resolve; the name is shared with the first
    /// registration and never freed.
    pub fn register_module<B, C>(&self, name: &str, version: u32, build: B) -> crate::Result<()>
    where
        B: BuildModule<C>,
        C: Cutter + 'static,
    {
        self.ensure_module_name(name)?;
        let name: &'static str = match self
            .modules
            .iter()
            .find_map(|(held, _)| (held == name).then_some(held))
        {
            Some(name) => name,
            None => Box::leak(name.to_string().into_boxed_str()),
        };
        let factory: Arc<Factory> = Arc::new(move |config| Arc::new(build(name, config)));
        let versions = match self.modules.get(name) {
            Some(versions) => versions,
            None => {
                let versions: ModuleVersions =
                    Arc::new(HopscotchMap::with_hasher(RandomState::default()));
                match self.modules.insert_if_absent(name, versions) {
                    None => self.modules.get(name).expect("just inserted"),
                    Some(held) => held,
                }
            }
        };
        versions.insert(version, factory);
        Ok(())
    }

    /// The names of the cutters this node has, sorted.
    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        let mut names: Vec<&'static str> = self.static_names().collect();
        for (name, _) in self.modules.iter() {
            names.push(name);
        }
        names.sort_unstable();
        names.dedup();
        names.into_iter()
    }

    /// The cutters this node has, written for a refusal to name them.
    pub fn provided(&self) -> String {
        let names: Vec<&str> = self.names().collect();
        provided(&names)
    }

    /// Whether `other` is this same set, which cuts alike.
    pub fn same_as(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.cutters, &other.cutters) && Arc::ptr_eq(&self.modules, &other.modules)
    }

    /// The cutter `name` at `version` cuts with, if this node provides it.
    ///
    /// A name this node lacks, or a version of a cutter it lacks, is refused
    /// rather than cut with another cutter or another version, so a node never
    /// cuts a field differently from the peer that declared it.
    pub fn cutter(&self, name: &str, version: u32, config: ChunkConfig) -> crate::Result<Cut> {
        if let Some(held) = self.held_name(name) {
            if let Some(build) = self
                .module(name, version)
                .or_else(|| self.cutters.get(name).cloned())
            {
                return self.check(held, version, build(config));
            }
            if let Some((reported, _)) = self
                .modules
                .get(name)
                .and_then(|versions| versions.iter().min_by_key(|(held, _)| *held))
            {
                return Err(RegistryError::VersionMismatch {
                    name: name.to_string(),
                    recorded: version,
                    reported,
                }
                .into());
            }
        }
        Err(UnknownCutter {
            name: name.to_string(),
            provided: self.provided(),
        }
        .into())
    }

    /// The cutter `name` at `version` cuts with, if it is the one `hash` pins
    /// or neither the definition nor the node names a module.
    pub fn resolve(
        &self,
        name: &str,
        version: u32,
        config: ChunkConfig,
        hash: Option<&str>,
    ) -> crate::Result<Cut> {
        let cutter = self.cutter(name, version, config)?;
        match (hash, cutter.hash()) {
            (Some(recorded), Some(held)) if recorded == held => Ok(cutter),
            (None, None) => Ok(cutter),
            (recorded, held) => Err(crate::Error::CutterHash(Box::new(super::CutterHash {
                name: name.to_string(),
                version,
                recorded: recorded.map(str::to_string),
                held: held.map(str::to_string),
            }))),
        }
    }

    /// The cutter `built` is, if it reports the name and `version` its
    /// registration and its definition name.
    fn check(
        &self,
        held: &'static str,
        version: u32,
        built: Arc<dyn Cutter>,
    ) -> crate::Result<Cut> {
        if built.name() != held {
            return Err(RegistryError::NameMismatch {
                registered: held,
                reported: built.name(),
            }
            .into());
        }
        if built.version() != version {
            return Err(RegistryError::VersionMismatch {
                name: held.to_string(),
                recorded: version,
                reported: built.version(),
            }
            .into());
        }
        Ok(Cut { cutter: built })
    }

    /// The module cutter held under `name` and `version`, if this node holds one.
    fn module(&self, name: &str, version: u32) -> Option<Arc<Factory>> {
        self.modules.get(name)?.get(&version)
    }

    /// The `'static` name this node holds `name` under, static or module.
    fn held_name(&self, name: &str) -> Option<&'static str> {
        self.modules
            .iter()
            .find_map(|(held, _)| (held == name).then_some(held))
            .or_else(|| self.cutters.get_key_value(name).map(|(held, _)| *held))
    }

    fn static_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.cutters.keys().copied()
    }
}

/// The text cutter, which every node has.
fn text_factory() -> Arc<Factory> {
    Arc::new(|config| Arc::new(TextCutter::new(config)))
}

/// The settings a registration is checked with, which no chunk is cut from.
fn probe() -> ChunkConfig {
    ChunkConfig {
        version: super::SplitterVersion::CURRENT,
        max_chars: 1,
        overlap: 0,
    }
}

/// The names `names`, written as a list: `'a', 'b' and 'c'`.
fn provided(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("'{name}'")).collect();
    match quoted.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}
