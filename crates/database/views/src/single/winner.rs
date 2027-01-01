//! The serving-the-winner step (`ViewGroupState`): every transaction that
//! changes a group's heads ends by making the group's position keys `d/vi/`
//! hold the outputs of exactly one head, the winner, by moving the
//! generation's entry count `h/vn/` by the keys it added and removed, and by
//! recording the same changes for the generation's view-level tree.

use std::collections::BTreeMap;

use cid::Cid;
use datastore::NamespaceView;
use defra_core::view_block::GroupingId;
use storage::corekv::{IterOptions, Key};
use storage::keys::view::{ViewEntryCountKey, ViewPositionKey};
use storage::merge::counter_i64;

use crate::error::{Error, Result};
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
    heads.iter().max_by_key(|head| rank(head))
}

/// What heads are ordered by: the served one has the greatest.
fn rank(head: &Head) -> (u64, Vec<u8>) {
    (head.priority, head.cid.to_bytes())
}

/// Splits `heads` into those a version written over them names, the `limit`
/// best, and those that stay heads beside it (`ViewHistoryLimits`' `named`
/// and `left`).
pub fn named_heads(mut heads: Vec<Head>, limit: usize) -> (Vec<Head>, Vec<Head>) {
    if heads.len() <= limit {
        return (heads, Vec::new());
    }
    heads.sort_by_cached_key(|head| std::cmp::Reverse(rank(head)));
    let left = heads.split_off(limit);
    (heads, left)
}

/// Whether two heads of one group in one generation, and so under one
/// definition, are equivalent: their member roots are equal, so they were
/// computed from the same members' read heads, give the same output, and do
/// not compete (`defra.view.sync.merge.equivalent`,
/// `ViewGroupMergeEquivalence`'s `Equiv`).
pub fn equivalent_heads(a: &Head, b: &Head) -> bool {
    a.root == b.root
}

/// Whether the group whose heads are `heads` is split: two of its heads
/// compete, with different members. Equivalent heads never split it.
pub fn competing(heads: &[Head]) -> bool {
    heads
        .split_first()
        .is_some_and(|(first, rest)| rest.iter().any(|head| !equivalent_heads(first, head)))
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

/// What the group `grouping_id` of `generation` of the view `view` serves now,
/// `head` being the winner its positions were written for. The positions move
/// only with the group's head key, which the caller's transaction read
/// validated, so the scan decides nothing more.
pub async fn read_served(
    datastore: &NamespaceView,
    view: u32,
    generation: u64,
    grouping_id: GroupingId,
    head: Cid,
) -> Result<Served> {
    // Most groups have one output: two point reads show it, for a fraction of
    // what opening a scan costs. A group's outputs count up from 0
    // (`Served::entries`).
    let first = ViewPositionKey::new(view, generation, grouping_id, 0);
    let Some(item) = datastore.get_parts(&first.bytes(), &[]).await? else {
        return Ok(Served {
            head,
            items: Vec::new(),
        });
    };
    let second = ViewPositionKey::new(view, generation, grouping_id, 1);
    if datastore.get_parts(&second.bytes(), &[]).await?.is_none() {
        return Ok(Served {
            head,
            items: vec![position_item(&first, &item)?],
        });
    }
    let opts = IterOptions::new()
        .with_prefix(ViewPositionKey::group_prefix(
            view,
            generation,
            &grouping_id,
        ))
        .with_validation(false);
    let mut iter = datastore.iterator(opts).await?;
    let mut items = Vec::new();
    while let Some(pair) = iter.next().await? {
        let key = ViewPositionKey::parse(&pair.key).ok_or_else(|| {
            Error::CorruptPosition(String::from_utf8_lossy(&pair.key).into_owned())
        })?;
        items.push(position_item(&key, &pair.value)?);
    }
    iter.close().await?;
    Ok(Served { head, items })
}

/// The item the position `key` holds, `value` being its bytes.
fn position_item(key: &ViewPositionKey, value: &[u8]) -> Result<Cid> {
    Cid::try_from(value).map_err(|_| Error::CorruptPosition(key.to_string()))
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
        .map_err(|_| Error::CorruptEntryCount(key.to_string()))?;
    Ok(i64::from_be_bytes(bytes))
}
