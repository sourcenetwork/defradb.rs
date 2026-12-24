use defra_core::view_block::GroupingId;

use super::read::{generation_prefix, grouping_id, view_and_generation};
use crate::corekv::Key;

/// The group head key: a group's stable identity, pointing at its current
/// version, or every competing head while heads compete.
///
/// Structure: `/vh/[ViewCollShortID]/[GenShortID]/[grouping ID]`, under the
/// headstore namespace (`h/vh/`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewGroupHeadKey {
    /// The view collection's short ID.
    pub view_collection: u32,
    /// The generation's short ID.
    pub generation: u64,
    /// The group's grouping ID.
    pub grouping_id: GroupingId,
}

impl ViewGroupHeadKey {
    /// The start of every group head key.
    pub const START: &'static [u8] = b"/vh/";

    /// The group head key of one group of one generation.
    pub fn new(view_collection: u32, generation: u64, grouping_id: GroupingId) -> Self {
        Self {
            view_collection,
            generation,
            grouping_id,
        }
    }

    /// Every group head key of one generation of one view.
    pub fn generation_prefix(view_collection: u32, generation: u64) -> Vec<u8> {
        generation_prefix(Self::START, view_collection, generation)
    }

    /// Reads back a key [`Key::bytes`] wrote. `None` for any other bytes,
    /// a key cut short or one with bytes after its grouping ID.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let rest = bytes.strip_prefix(Self::START)?;
        let (view_collection, generation, rest) = view_and_generation(rest)?;
        let (grouping_id, rest) = grouping_id(rest)?;
        rest.is_empty()
            .then_some(Self::new(view_collection, generation, grouping_id))
    }
}

impl Key for ViewGroupHeadKey {
    fn bytes(&self) -> Vec<u8> {
        let mut buf = Self::generation_prefix(self.view_collection, self.generation);
        buf.extend_from_slice(&self.grouping_id.0);
        buf
    }

    fn to_string(&self) -> String {
        format!(
            "/vh/{}/{}/{}",
            self.view_collection,
            self.generation,
            hex::encode(self.grouping_id.0)
        )
    }
}
