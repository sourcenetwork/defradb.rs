//! The cutter a registered module provides: the host turns the module's ranges into
//! chunks and hashes them, so a module decides where a text is cut and nothing else.

use serde::{Deserialize, Serialize};

use super::{from_ranges, Chunk, ChunkConfig, Cutter};

/// What a cut asks a module, as JSON.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    /// The text to cut, in the bytes the ranges name.
    text: &'a str,
    /// The most characters a chunk may hold, as the definition sets it.
    max_chars: usize,
    /// How many sentences a chunk may repeat from the chunk before it.
    overlap: usize,
}

/// What a module answers a cut with, as JSON.
#[derive(Debug, Deserialize)]
struct Answer {
    /// The text's chunks, in reading order, as character ranges into it.
    ranges: Vec<(usize, usize)>,
}

/// A module a cut runs: given the JSON record of one cut, the JSON ranges.
pub trait CutModule: Send + Sync {
    /// The module's answer to `request`, or the module's own refusal.
    fn run(&self, request: &[u8]) -> crate::Result<Vec<u8>>;
}

/// The cutter a module registered under a name and version provides.
pub struct ModuleCutter<M> {
    name: &'static str,
    version: u32,
    config: ChunkConfig,
    /// Hex SHA-256 of the module's bytes, which the definition records.
    hash: String,
    module: M,
}

impl<M> ModuleCutter<M> {
    /// The cutter `name` at `version` provides through `module`, cutting with
    /// `config` as the definition sets it. `hash` is the module's hex SHA-256.
    pub fn new<H>(name: &'static str, version: u32, config: ChunkConfig, hash: H, module: M) -> Self
    where
        H: Into<String>,
    {
        Self {
            name,
            version,
            config,
            hash: hash.into(),
            module,
        }
    }
}

impl<M> std::fmt::Debug for ModuleCutter<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModuleCutter")
            .field("name", &self.name)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

impl<M> Cutter for ModuleCutter<M>
where
    M: CutModule,
{
    fn name(&self) -> &'static str {
        self.name
    }

    fn version(&self) -> u32 {
        self.version
    }

    fn hash(&self) -> Option<&str> {
        Some(&self.hash)
    }

    fn cut(&self, source: &str) -> crate::Result<Vec<Chunk>> {
        let request = serde_json::to_vec(&Request {
            text: source,
            max_chars: self.config.max_chars,
            overlap: self.config.overlap,
        })
        .map_err(|error| self.refused(format!("the cut could not be written: {error}")))?;
        let answer = self
            .module
            .run(&request)
            .map_err(|error| self.refused(error.to_string()))?;
        let answer: Answer = serde_json::from_slice(&answer)
            .map_err(|error| self.refused(format!("its answer is not a cut: {error}")))?;
        self.chunks(source, &answer.ranges)
    }
}

impl<M> ModuleCutter<M> {
    /// The chunks `ranges` name, if they cut `text` as this definition allows.
    fn chunks(&self, text: &str, ranges: &[(usize, usize)]) -> crate::Result<Vec<Chunk>> {
        let chunks = from_ranges(text, ranges).map_err(|error| self.refused(error.to_string()))?;
        let longest = self.config.max_chars.max(1);
        if let Some(chunk) = chunks
            .iter()
            .find(|chunk| chunk.text.chars().count() > longest)
        {
            let chars = chunk.text.chars().count();
            return Err(self.refused(format!(
                "a chunk of {chars} characters is longer than the definition's {longest}"
            )));
        }
        Ok(chunks)
    }

    /// A cut this module lost, named as the definition writes the cutter.
    fn refused<S>(&self, reason: S) -> crate::Error
    where
        S: Into<String>,
    {
        crate::Error::Cut {
            name: self.name.to_string(),
            version: self.version,
            reason: reason.into(),
        }
    }
}
