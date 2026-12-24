//! The serving-the-winner step (`ViewGroupState`): every transaction that
//! changes a group's heads ends by making the group's position keys `d/vi/`
//! hold the outputs of exactly one head, the winner, by moving the
//! generation's entry count `h/vn/` by the keys it added and removed, and by
//! recording the same changes for the generation's view-level tree.

use std::collections::BTreeMap;

use cid::Cid;
use datastore::NamespaceView;
use defra_core::view_block::GroupingId;
use storage::corekv::Key;
use storage::keys::view::{ViewEntryCountKey, ViewPositionKey};
use storage::merge::counter_i64;

use crate::error::Result;
use crate::tree::TreeEdits;

/// One head of a group: its header's CID, priority and member root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    /// The header's CID.
    pub cid: Cid,
    /// The header's priority.
    pub priority: u64,
    /// The header's member root.
    pub root: Option<Cid>,
}

/// The head every node picks from `heads`: the highest priority, then the
/// greater CID compared as binary bytes, as `LwwField` breaks its ties.
pub fn choose_head(heads: &[Head]) -> Option<&Head> {
    heads
        .iter()
        .max_by(|a, b| (a.priority, a.cid.to_bytes()).cmp(&(b.priority, b.cid.to_bytes())))
}

/// What a group serves: its winner's header CID and the CIDs of the
/// winner's view items, in output order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Served {
    /// The winner's header CID.
    pub head: Cid,
    /// The winner's view items, by output index.
    pub items: Vec<Cid>,
}

impl Served {
    /// The position entries it calls for: one per output, each naming the
    /// item at its index, or for an empty version the reserved marker
    /// naming its header.
    fn entries(&self) -> BTreeMap<u32, Cid> {
        if self.items.is_empty() {
            return BTreeMap::from([(ViewPositionKey::EMPTY_GROUP_INDEX, self.head)]);
        }
        self.items
            .iter()
            .enumerate()
            .map(|(index, item)| (index as u32, *item))
            .collect()
    }
}

/// Makes the group `grouping_id` of `generation` of the view `view` serve
/// `new` in place of `old`, what it served as the heads the caller read
/// said: puts for the new winner's positions, deletes for the positions
/// only the old one had, and one blind merge of the entry count by the
/// keys added less the keys removed. It reads no position key. Each put
/// and delete is recorded in `tree`, which the caller applies to the
/// generation's persisted view-level tree before the transaction commits.
#[allow(clippy::too_many_arguments)]
pub async fn serve_winner(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    generation: u64,
    grouping_id: GroupingId,
    old: Option<&Served>,
    new: Option<&Served>,
    tree: &mut TreeEdits,
) -> Result<()> {
    let old = old.map(Served::entries).unwrap_or_default();
    let new = new.map(Served::entries).unwrap_or_default();
    let key = |index: u32| ViewPositionKey::new(view, generation, grouping_id, index).bytes();
    let mut delta = 0i64;
    for (index, item) in &new {
        if !old.contains_key(index) {
            delta += 1;
        }
        if old.get(index) != Some(item) {
            datastore.set(&key(*index), &item.to_bytes()).await?;
            tree.put(&grouping_id, *index, item);
        }
    }
    for index in old.keys().filter(|index| !new.contains_key(index)) {
        datastore.delete(&key(*index)).await?;
        tree.delete(&grouping_id, *index);
        delta -= 1;
    }
    if delta != 0 {
        headstore
            .merge(
                &ViewEntryCountKey::new(view, generation).bytes(),
                &counter_i64(delta),
            )
            .await?;
    }
    Ok(())
}

/// How many position keys `generation` of the view `view` holds, from a
/// snapshot read that decides nothing.
pub async fn entry_count(headstore: &NamespaceView, view: u32, generation: u64) -> Result<i64> {
    let key = ViewEntryCountKey::new(view, generation);
    let Some(bytes) = headstore.get_parts(&key.bytes(), &[]).await? else {
        return Ok(0);
    };
    let bytes: [u8; 8] = bytes
        .as_ref()
        .try_into()
        .map_err(|_| crate::Error::CorruptEntryCount(key.to_string()))?;
    Ok(i64::from_be_bytes(bytes))
}
