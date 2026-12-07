//! The interface a `@chunk` cutter implements, and the built-in text one.
//!
//! A definition names a cutter and the version of its rules, and every path
//! that cuts a field's text asks for that cutter instead of calling a splitter
//! directly. A second way of cutting is a second implementation under a new
//! name, never an edit to a released one: two nodes cut a text alike only on
//! the same name and version.

use super::{split, Chunk, ChunkConfig};

/// The name a `@chunk` definition writes for the built-in text cutter.
pub const TEXT_CUTTER: &str = "text";

/// A way of cutting a `@chunk` field's text into chunks.
pub trait Cutter {
    /// The cutter's name, as a field definition writes it.
    fn name(&self) -> &'static str;

    /// The version of the cutter's rules. Required: there is no unnamed or
    /// unversioned cutter.
    fn version(&self) -> u32;

    /// The chunks `source` cuts into.
    fn cut(&self, source: &str) -> Vec<Chunk>;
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

    fn cut(&self, source: &str) -> Vec<Chunk> {
        split(source, &self.config)
    }
}

/// The cutter a definition naming `name` cuts with, if this build provides it.
///
/// A name this build lacks is refused rather than cut with another cutter, so a
/// node never cuts a field differently from the peer that declared it.
pub fn cutter(name: &str, config: ChunkConfig) -> crate::Result<TextCutter> {
    match name {
        TEXT_CUTTER => Ok(TextCutter::new(config)),
        _ => Err(UnknownCutter {
            name: name.to_string(),
        }
        .into()),
    }
}

/// A definition names a cutter this build lacks, so it cannot cut or check its chunks.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "@chunk cutter '{name}' is not provided by this node, which provides {}. Upgrade the node to write or check these chunks",
    provided_cutters()
)]
pub struct UnknownCutter {
    pub name: String,
}

/// The cutters this build provides, for the refusal to name them.
fn provided_cutters() -> String {
    format!("'{TEXT_CUTTER}'")
}
