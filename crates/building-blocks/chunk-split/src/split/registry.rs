//! The cutters one node has: the built-in text one, and those registered on
//! its builder.
//!
//! The set is built once, when the node is built, and never changes, so it is
//! a plain map behind an `Arc` that every holder (the database, the query
//! engine) shares by value.

use std::ops::Deref;
use std::sync::Arc;

use rapidhash::{HashMapExt, RapidHashMap};

use super::{Chunk, ChunkConfig, Cutter, TextCutter, UnknownCutter, TEXT_CUTTER};

/// A cutter built from a field's settings.
type Factory = dyn Fn(ChunkConfig) -> Arc<dyn Cutter> + Send + Sync;

/// Builds the cutter a field's settings ask for.
pub trait BuildCutter<C>: Fn(ChunkConfig) -> C + Send + Sync + 'static {}

impl<B, C> BuildCutter<C> for B where B: Fn(ChunkConfig) -> C + Send + Sync + 'static {}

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
    pub fn cut(&self, source: &str) -> Vec<Chunk> {
        self.cutter.cut(source)
    }
}

/// The cutters of one node. Cloning shares the same set.
#[derive(Clone)]
pub struct Cutters {
    // A plain map rather than a `HopscotchMap`: it is built once and never
    // written again, so threads only ever read it through the shared `Arc`.
    cutters: Arc<RapidHashMap<&'static str, Arc<Factory>>>,
    // The names a refusal lists, written once when the node is built.
    provided: Arc<str>,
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
            provided: Arc::from(provided(&[TEXT_CUTTER])),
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
        let mut names: Vec<&'static str> = cutters.keys().copied().collect();
        names.sort_unstable();
        let cutters = Self {
            cutters: Arc::new(cutters),
            provided: Arc::from(provided(&names)),
        };
        for name in names {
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

    /// The names of the cutters this node has, sorted.
    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        let mut names: Vec<&'static str> = self.cutters.keys().copied().collect();
        names.sort_unstable();
        names.into_iter()
    }

    /// The cutters this node has, written for a refusal to name them.
    pub fn provided(&self) -> &str {
        &self.provided
    }

    /// Whether `other` is this same set, which cuts alike.
    pub fn same_as(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.cutters, &other.cutters)
    }

    /// The cutter `name` cuts with, if this node provides it at `config`'s
    /// version.
    ///
    /// A name this node lacks, or a cutter whose rules are another version
    /// than the definition records, is refused rather than cut with another
    /// cutter or another version, so a node never cuts a field differently
    /// from the peer that declared it.
    pub fn cutter(&self, name: &str, config: ChunkConfig) -> crate::Result<Cut> {
        let build = self.cutters.get(name).ok_or_else(|| UnknownCutter {
            name: name.to_string(),
            provided: self.provided.to_string(),
        })?;
        let cutter = build(config);
        if cutter.version() != config.version.number() {
            return Err(RegistryError::VersionMismatch {
                name: name.to_string(),
                recorded: config.version.number(),
                reported: cutter.version(),
            }
            .into());
        }
        Ok(Cut { cutter })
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
