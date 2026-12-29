//! A pull's received versions, assembled from the entries of the peer's
//! view-level tree that differ from this node's and from the blocks those
//! entries name. A version leaves the assembly only whole: its header and
//! every item its output count names, each checked
//! (`defra.view.sync.admission.complete`, `.invalid`,
//! `.header_fits_view`, `.parents_once`). Nothing is stored here: a version
//! is held in memory until its admission stores it, so one the pull fetched
//! only in part is dropped with the pull, or as soon as the walk has passed
//! its group: the tree names all of a group's entries together, so nothing
//! more of it can come ([`Assembly::pass`], `proofs/lean/ViewPullWindow.lean`).

use std::collections::BTreeMap;

use cid::Cid;
use defra_core::block::generate_cid_from_bytes;
use defra_core::view_block::{GroupHeader, GroupShape, GroupingId, ViewItem};
use prolly::Difference;
use rapidhash::{HashMapExt, RapidHashMap};
use storage::keys::view::ViewPositionKey;

use super::refusal::Refusal;
use crate::tree::parse_tree_key;
use crate::Error;

/// A version received whole and checked, ready to admit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivedVersion {
    /// The header's CID.
    pub header_cid: Cid,
    /// The header.
    pub header: GroupHeader,
    /// The header's bytes.
    pub header_bytes: Vec<u8>,
    /// The group's grouping ID.
    pub grouping_id: GroupingId,
    /// Its items, by output index: each CID and its bytes.
    pub items: Vec<(Cid, Vec<u8>)>,
}

/// One version being assembled.
#[derive(Default)]
struct Pending {
    grouping_id: Option<GroupingId>,
    header: Option<(GroupHeader, Vec<u8>)>,
    items: BTreeMap<u64, (Cid, Vec<u8>)>,
    waiting: Vec<(Cid, Vec<u8>, GroupingId, u32)>,
    /// The latest group whose entry gave something of this version.
    group: Option<GroupingId>,
}

impl Pending {
    fn incomplete(&self, header: Cid) -> Refusal {
        Refusal::Incomplete {
            header,
            count: self.header.as_ref().map_or(0, |(header, _)| header.count),
            sent: self.items.len() + self.waiting.len(),
        }
    }
}

/// The versions of one pull, under one view definition.
pub struct Assembly {
    definition: Cid,
    shape: GroupShape,
    /// The peer's entries whose blocks have not come yet.
    entries: RapidHashMap<Cid, (GroupingId, u32)>,
    pending: RapidHashMap<Cid, Pending>,
    refused: RapidHashMap<Cid, Refusal>,
    /// The blocks asked for, each with the group whose entry led to it.
    asked: RapidHashMap<Cid, GroupingId>,
    /// The group the walk is in.
    reached: Option<GroupingId>,
    /// The entries of passed groups whose blocks never came: how many, and
    /// the first.
    unsent: Option<(Cid, usize)>,
}

impl Assembly {
    /// An assembly of versions of the definition `definition`, whose groups
    /// have `shape`.
    pub fn new(definition: Cid, shape: GroupShape) -> Self {
        Self {
            definition,
            shape,
            entries: RapidHashMap::new(),
            pending: RapidHashMap::new(),
            refused: RapidHashMap::new(),
            asked: RapidHashMap::new(),
            reached: None,
            unsent: None,
        }
    }

    /// Takes a page of the walk's differences, the local tree on the left
    /// and the peer's on the right, and returns the CIDs of the blocks the
    /// peer's entries name that are not asked for yet. An entry only the
    /// local tree has is never acted on (`defra.view.sync.pull.absence`).
    pub fn entries(&mut self, differences: &[Difference]) -> Vec<Cid> {
        let mut wanted = Vec::new();
        for difference in differences {
            if let Some((grouping_id, _)) = parse_tree_key(&difference.key) {
                self.reached = self.reached.max(Some(grouping_id));
            }
            let Some(value) = &difference.right else {
                continue;
            };
            let (Some((grouping_id, index)), Ok(cid)) = (
                parse_tree_key(&difference.key),
                Cid::try_from(value.as_slice()),
            ) else {
                continue;
            };
            self.entries.insert(cid, (grouping_id, index));
            if self.asked.insert(cid, grouping_id).is_none() {
                wanted.push(cid);
            }
        }
        wanted
    }

    /// Takes blocks the peer sent, each checked against its CID and then as
    /// what its position says it is, and returns the CIDs of the headers the
    /// items name that are not asked for yet.
    pub fn blocks(&mut self, blocks: Vec<(Cid, Vec<u8>)>) -> Vec<Cid> {
        let mut wanted = Vec::new();
        for (cid, bytes) in blocks {
            if generate_cid_from_bytes(&bytes).ok() != Some(cid) {
                self.refuse_entry(cid, Refusal::CidMismatch { cid });
                continue;
            }
            match self.entries.remove(&cid) {
                Some((grouping_id, ViewPositionKey::EMPTY_GROUP_INDEX)) => {
                    self.header(cid, bytes, Some(grouping_id));
                }
                Some((grouping_id, index)) => {
                    if let Some(header) = self.item(cid, bytes, grouping_id, index) {
                        if self.asked.insert(header, grouping_id).is_none() {
                            wanted.push(header);
                        }
                    }
                }
                None => self.header(cid, bytes, None),
            }
        }
        wanted
    }

    /// Lets go of every group before the one the walk is in, once the blocks
    /// of its entries were asked for: a version of it that is not whole can
    /// never become so, and is refused as incomplete.
    pub fn pass(&mut self) {
        let Some(reached) = self.reached else {
            return;
        };
        self.asked.retain(|_, group| *group >= reached);
        let refused = &mut self.refused;
        let unsent = &mut self.unsent;
        self.entries.retain(|cid, (group, _)| {
            let kept = *group >= reached;
            if !kept && !refused.contains_key(cid) {
                unsent.get_or_insert((*cid, 0)).1 += 1;
            }
            kept
        });
        self.pending.retain(|cid, pending| {
            let kept = pending.group.is_some_and(|group| group >= reached);
            if !kept {
                let refusal = pending.incomplete(*cid);
                refused.entry(*cid).or_insert(refusal);
            }
            kept
        });
    }

    /// The versions now whole, each leaving the assembly.
    pub fn complete(&mut self) -> Vec<ReceivedVersion> {
        let whole: Vec<Cid> = self
            .pending
            .iter()
            .filter(|(_, pending)| {
                pending.header.as_ref().is_some_and(|(header, _)| {
                    pending.items.len() as u64 == header.count && pending.waiting.is_empty()
                })
            })
            .map(|(cid, _)| *cid)
            .collect();
        whole
            .into_iter()
            .filter_map(|cid| {
                let pending = self.pending.remove(&cid)?;
                let (header, header_bytes) = pending.header?;
                let grouping_id = pending.grouping_id?;
                Some(ReceivedVersion {
                    header_cid: cid,
                    header,
                    header_bytes,
                    grouping_id,
                    items: pending.items.into_values().collect(),
                })
            })
            .collect()
    }

    /// Ends the assembly: the versions refused, those the peer left
    /// incomplete, and the blocks its entries name that it never sent, each
    /// with why. A pull with none of them covered the peer's whole answer.
    pub fn finish(mut self) -> Vec<(Cid, Refusal)> {
        for cid in std::mem::take(&mut self.entries).into_keys() {
            if !self.refused.contains_key(&cid) {
                self.unsent.get_or_insert((cid, 0)).1 += 1;
            }
        }
        if let Some((cid, count)) = self.unsent {
            self.refused.insert(cid, Refusal::NotSent { cid, count });
        }
        for (cid, pending) in std::mem::take(&mut self.pending) {
            let refusal = pending.incomplete(cid);
            self.refused.entry(cid).or_insert(refusal);
        }
        let mut refused: Vec<(Cid, Refusal)> = self.refused.into_iter().collect();
        refused.sort_by_key(|(cid, _)| cid.to_bytes());
        refused
    }

    /// How many versions are held that are not whole.
    pub fn held(&self) -> usize {
        self.pending.len()
    }

    /// The shape every group of the pull's view has.
    pub fn shape(&self) -> &GroupShape {
        &self.shape
    }

    /// Whether any entry of the peer's answer was refused or left
    /// incomplete so far.
    pub fn has_refusals(&self) -> bool {
        !self.refused.is_empty()
    }

    fn header(&mut self, cid: Cid, bytes: Vec<u8>, position: Option<GroupingId>) {
        if self.refused.contains_key(&cid) {
            return;
        }
        let header = match GroupHeader::admit(&bytes, &self.shape) {
            Ok(header) => header,
            Err(error) => {
                return self.refuse(
                    cid,
                    Refusal::Header {
                        cid,
                        reason: error.to_string(),
                    },
                );
            }
        };
        if header.view != self.definition {
            return self.refuse(
                cid,
                Refusal::HeaderDefinition {
                    cid,
                    found: header.view,
                    expected: self.definition,
                },
            );
        }
        let grouping_id = match header.grouping_id() {
            Ok(id) => id,
            Err(error) => {
                return self.refuse(
                    cid,
                    Refusal::Header {
                        cid,
                        reason: error.to_string(),
                    },
                );
            }
        };
        if position.is_some_and(|position| position != grouping_id || header.count != 0) {
            return self.refuse(
                cid,
                Refusal::Misplaced {
                    cid,
                    index: ViewPositionKey::EMPTY_GROUP_INDEX,
                },
            );
        }
        let pending = self.pending.entry(cid).or_default();
        pending.group = pending.group.max(position);
        pending.grouping_id = Some(grouping_id);
        pending.header = Some((header, bytes));
        let waiting = std::mem::take(&mut pending.waiting);
        for (item, item_bytes, grouping_id, index) in waiting {
            self.place(cid, item, item_bytes, grouping_id, index);
        }
    }

    /// Checks an item's own bytes and returns the header it names; the item
    /// waits for that header unless it is here already.
    fn item(
        &mut self,
        cid: Cid,
        bytes: Vec<u8>,
        grouping_id: GroupingId,
        index: u32,
    ) -> Option<Cid> {
        let item = match ViewItem::accept(&bytes) {
            Ok(item) => item,
            Err(error) => {
                self.refused.insert(
                    cid,
                    Refusal::ItemBytes {
                        cid,
                        reason: error.to_string(),
                    },
                );
                return None;
            }
        };
        let header = item.group;
        if self.refused.contains_key(&header) {
            return None;
        }
        let pending = self.pending.entry(header).or_default();
        pending.group = pending.group.max(Some(grouping_id));
        if pending.header.is_some() {
            self.place(header, cid, bytes, grouping_id, index);
        } else {
            pending.waiting.push((cid, bytes, grouping_id, index));
        }
        Some(header)
    }

    /// Puts an item into its version, whose header is here: it must be one
    /// of the version's, at the position its index and group name.
    fn place(
        &mut self,
        header_cid: Cid,
        cid: Cid,
        bytes: Vec<u8>,
        grouping_id: GroupingId,
        index: u32,
    ) {
        let Some(pending) = self.pending.get_mut(&header_cid) else {
            return;
        };
        let Some((header, _)) = &pending.header else {
            return;
        };
        let checked = ViewItem::accept(&bytes)
            .and_then(|item| item.check_in_version(&header_cid, header).map(|()| item));
        let item = match checked {
            Ok(item) => item,
            Err(error) => {
                return self.refuse(
                    header_cid,
                    Refusal::Item {
                        cid,
                        header: header_cid,
                        reason: error.to_string(),
                    },
                );
            }
        };
        if pending.grouping_id != Some(grouping_id) || item.index != u64::from(index) {
            return self.refuse(header_cid, Refusal::Misplaced { cid, index });
        }
        pending.items.insert(item.index, (cid, bytes));
    }

    /// Refuses the version under `header`, dropping what of it was fetched.
    fn refuse(&mut self, header: Cid, refusal: Refusal) {
        self.pending.remove(&header);
        self.refused.insert(header, refusal);
    }

    /// Refuses the entry a block that does not match its CID was sent for.
    fn refuse_entry(&mut self, cid: Cid, refusal: Refusal) {
        self.refused.insert(cid, refusal);
    }
}

/// Checks a header fetched to compare a version with the group's heads
/// (`defra.view.sync.admission.ancestry_fetch`): its bytes match its CID, are
/// canonical, name their parents once and in order, and fit the view. An
/// invalid one is treated as missing.
pub fn check_ancestor(cid: &Cid, bytes: &[u8], shape: &GroupShape) -> crate::Result<GroupHeader> {
    if generate_cid_from_bytes(bytes).ok().as_ref() != Some(cid) {
        return Err(Error::Refused(Box::new(Refusal::CidMismatch { cid: *cid })));
    }
    GroupHeader::admit(bytes, shape).map_err(|error| {
        Error::Refused(Box::new(Refusal::Header {
            cid: *cid,
            reason: error.to_string(),
        }))
    })
}
