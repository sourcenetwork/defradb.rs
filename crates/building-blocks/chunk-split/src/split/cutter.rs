//! The interface a `@chunk` cutter implements, and the built-in text one.
//!
//! A definition names a cutter and the version of its rules, and every path
//! that cuts a field's text asks for that cutter instead of calling a splitter
//! directly. A second way of cutting is a registered implementation under a new
//! name, never an edit to a released one: two nodes cut a text alike only on
//! the same name and version.

use super::{split, Chunk, ChunkConfig};

/// The name a `@chunk` definition writes for the built-in text cutter.
pub const TEXT_CUTTER: &str = "text";

/// A way of cutting a `@chunk` field's text into chunks.
///
/// One cutter of a node is shared by every thread that cuts, so it is
/// `Send + Sync` and takes no `&mut self`: a cutter that keeps state must keep
/// it in atomics or a lock.
pub trait Cutter: Send + Sync {
    /// The cutter's name, as a field definition writes it.
    fn name(&self) -> &'static str;

    /// The version of the cutter's rules. Required: there is no unnamed or
    /// unversioned cutter.
    fn version(&self) -> u32;

    /// The chunks `source` cuts into, or the failure that lost the cut.
    fn cut(&self, source: &str) -> crate::Result<Vec<Chunk>>;

    /// Hex SHA-256 of the module this cutter runs; `None` for one of this build.
    fn hash(&self) -> Option<&str> {
        None
    }
}

/// The text splitter, the cutter of every `@chunk` field that names none other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextCutter {
    config: ChunkConfig,
}

impl TextCutter {
    /// The text cutter that cuts with `config`.
    pub const fn new(config: ChunkConfig) -> Self {
        Self { config }
    }

    /// The settings this cutter cuts with.
    pub const fn config(&self) -> &ChunkConfig {
        &self.config
    }
}

impl Cutter for TextCutter {
    fn name(&self) -> &'static str {
        TEXT_CUTTER
    }

    fn version(&self) -> u32 {
        self.config.version.number()
    }

    fn cut(&self, source: &str) -> crate::Result<Vec<Chunk>> {
        Ok(split(source, &self.config))
    }
}

/// A definition names a cutter this node lacks, so it cannot cut or check its chunks.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "@chunk cutter '{name}' is not provided by this node, which provides {provided}. Upgrade the node to write or check these chunks"
)]
pub struct UnknownCutter {
    pub name: String,
    /// The cutters the refusing node has, for the refusal to name them.
    pub provided: String,
}

/// A definition names a cutter whose module this node does not hold, or holds at other bytes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "@chunk cutter '{name}' version {version} does not cut with the module this definition records: the definition records module {}, and this node holds {}. Register the module the definition records on this node, so every node cuts this text alike",
    recorded_of(.recorded),
    held_of(.held)
)]
pub struct CutterHash {
    pub name: String,
    pub version: u32,
    /// Hex SHA-256 the definition records, if it records one.
    pub recorded: Option<String>,
    /// Hex SHA-256 of the module this node holds, if it holds one.
    pub held: Option<String>,
}

/// The module a definition records, as a [`CutterHash`] refusal names it.
fn recorded_of(recorded: &Option<String>) -> String {
    match recorded {
        Some(hash) => hash.clone(),
        None => "none".to_string(),
    }
}

/// The module this node holds, as a [`CutterHash`] refusal names it.
fn held_of(held: &Option<String>) -> String {
    match held {
        Some(hash) => format!("module {hash}"),
        None => "no module under that name and version".to_string(),
    }
}
