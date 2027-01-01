use super::read::{separator, uvarint, uvarint_u32, view_prefix};
use crate::corekv::Key;
use crate::keys::utils::encode_uvarint_ascending;

/// The root of a generation's persisted view-level tree: present only for a
/// generation whose view is stored `Materialized`, holding the root node's
/// 32-byte hash, or nothing for an empty tree. The prolly-node reclaim keeps
/// every node a stored root reaches (`stores::prolly_nodes`).
///
/// Structure: `/vp/[ViewCollShortID]/[GenShortID]`, under the headstore
/// namespace (`h/vp/`). The key ends at the generation, with no separator
/// after it, so its entity is the view collection alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewTreeRootKey {
    /// The view collection's short ID.
    pub view_collection: u32,
    /// The generation's short ID.
    pub generation: u64,
}

impl ViewTreeRootKey {
    /// The start of every tree root key.
    pub const START: &'static [u8] = b"/vp/";

    /// The tree root key of one generation.
    pub fn new(view_collection: u32, generation: u64) -> Self {
        Self {
            view_collection,
            generation,
        }
    }

    /// Every tree root key of one view, whatever its generation.
    pub fn view_prefix(view_collection: u32) -> Vec<u8> {
        view_prefix(Self::START, view_collection)
    }

    /// Reads back a key [`Key::bytes`] wrote. `None` for any other bytes,
    /// a key cut short or one with bytes after its generation.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let rest = bytes.strip_prefix(Self::START)?;
        let (view_collection, rest) = uvarint_u32(rest)?;
        let (generation, rest) = uvarint(separator(rest)?)?;
        rest.is_empty()
            .then_some(Self::new(view_collection, generation))
    }
}

impl Key for ViewTreeRootKey {
    fn bytes(&self) -> Vec<u8> {
        encode_uvarint_ascending(Self::view_prefix(self.view_collection), self.generation)
    }

    fn to_string(&self) -> String {
        format!("/vp/{}/{}", self.view_collection, self.generation)
    }
}
