//! A view-level tree key: the 32-byte grouping ID, then the output index
//! as a 4-byte big-endian `u32` (`ViewTreeEntry.treeKey`), so keys compare
//! bytewise as grouping IDs, then indexes as numbers.

use defra_core::view_block::GroupingId;

/// How many bytes every view-level tree key takes.
pub const TREE_KEY_LEN: usize = 36;

/// The tree key of the output at `output_index` of the group `grouping_id`.
pub fn tree_key(grouping_id: &GroupingId, output_index: u32) -> [u8; TREE_KEY_LEN] {
    let mut key = [0; TREE_KEY_LEN];
    key[..32].copy_from_slice(&grouping_id.0);
    key[32..].copy_from_slice(&output_index.to_be_bytes());
    key
}
