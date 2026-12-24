use defra_core::view_block::GroupingId;

use super::read::{
    generation_prefix, grouping_id, separator, uvarint_u32, view_and_generation, view_prefix,
};
use crate::corekv::Key;
use crate::keys::utils::{encode_uvarint_ascending, SEPARATOR};

/// The position key: where a node serves a view item from, the item's CID
/// as its value. A query reads the serving generation in key order: groups
/// by grouping ID, a group's items by output index.
///
/// Structure: `/vi/[ViewCollShortID]/[GenShortID]/[grouping ID]/[output index]`,
/// under the datastore namespace (`d/vi/`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewPositionKey {
    /// The view collection's short ID.
    pub view_collection: u32,
    /// The generation's short ID.
    pub generation: u64,
    /// The group's grouping ID.
    pub grouping_id: GroupingId,
    /// The item's place among its group's outputs.
    pub output_index: u32,
}

impl ViewPositionKey {
    /// The start of every position key.
    pub const START: &'static [u8] = b"/vi/";

    /// The reserved output index whose value is the header CID of a group's
    /// empty version. It sorts after every other index of its group.
    pub const EMPTY_GROUP_INDEX: u32 = u32::MAX;

    /// The position key of one output of one group.
    pub fn new(
        view_collection: u32,
        generation: u64,
        grouping_id: GroupingId,
        output_index: u32,
    ) -> Self {
        Self {
            view_collection,
            generation,
            grouping_id,
            output_index,
        }
    }

    /// Every position key of one view, whatever its generation.
    pub fn view_prefix(view_collection: u32) -> Vec<u8> {
        view_prefix(Self::START, view_collection)
    }

    /// Every position key of one generation of one view.
    pub fn generation_prefix(view_collection: u32, generation: u64) -> Vec<u8> {
        generation_prefix(Self::START, view_collection, generation)
    }

    /// Every position key of one group of one generation.
    pub fn group_prefix(
        view_collection: u32,
        generation: u64,
        grouping_id: &GroupingId,
    ) -> Vec<u8> {
        let mut buf = Self::generation_prefix(view_collection, generation);
        buf.extend_from_slice(&grouping_id.0);
        buf.push(SEPARATOR);
        buf
    }

    /// Whether this is a group's reserved empty-version entry rather than an
    /// item.
    pub fn is_empty_group(&self) -> bool {
        self.output_index == Self::EMPTY_GROUP_INDEX
    }

    /// Reads back a key [`Key::bytes`] wrote. `None` for any other bytes,
    /// a key cut short or one with bytes after its output index.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let rest = bytes.strip_prefix(Self::START)?;
        let (view_collection, generation, rest) = view_and_generation(rest)?;
        let (grouping_id, rest) = grouping_id(rest)?;
        let (output_index, rest) = uvarint_u32(separator(rest)?)?;
        rest.is_empty().then_some(Self::new(
            view_collection,
            generation,
            grouping_id,
            output_index,
        ))
    }
}

impl Key for ViewPositionKey {
    fn bytes(&self) -> Vec<u8> {
        encode_uvarint_ascending(
            Self::group_prefix(self.view_collection, self.generation, &self.grouping_id),
            u64::from(self.output_index),
        )
    }

    fn to_string(&self) -> String {
        format!(
            "/vi/{}/{}/{}/{}",
            self.view_collection,
            self.generation,
            hex::encode(self.grouping_id.0),
            self.output_index
        )
    }
}
