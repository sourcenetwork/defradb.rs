//! A pull's received versions, assembled from the entries of the peer's
//! view-level tree that differ from this node's and from the blocks those
//! entries name. A version leaves the assembly only whole: its header and
//! every item its output count names, each checked
//! (`defra.view.sync.admission.complete`, `.invalid`,
//! `.header_fits_view`, `.parents_once`). Nothing is stored here: a version
//! is held in memory until its admission stores it, so one the pull fetched
//! only in part is dropped with the pull.

use std::collections::BTreeMap;

use cid::Cid;
use defra_core::block::generate_cid_from_bytes;
use defra_core::view_block::{GroupHeader, GroupShape, GroupingId, ViewItem};
use prolly::Difference;
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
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
}

/// The versions of one pull, under one view definition.
pub struct Assembly {
    definition: Cid,
    shape: GroupShape,
    /// The peer's entries whose blocks have not come yet.
    entries: RapidHashMap<Cid, (GroupingId, u32)>,
    pending: RapidHashMap<Cid, Pending>,
    refused: RapidHashMap<Cid, Refusal>,
    asked: RapidHashSet<Cid>,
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
            asked: RapidHashSet::new(),
        }
    }

    /// Takes a page of the walk's differences, the local tree on the left
    /// and the peer's on the right, and returns the CIDs of the blocks the
    /// peer's entries name that are not asked for yet. An entry only the
    /// local tree has is never acted on (`defra.view.sync.pull.absence`).
    pub fn entries(&mut self, differences: &[Difference]) -> Vec<Cid> {
        let mut wanted = Vec::new();
        for difference in differences {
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
            if self.asked.insert(cid) {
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
                        if self.asked.insert(header) {
                            wanted.push(header);
                        }
                    }
                }
                None => self.header(cid, bytes, None),
            }
        }
        wanted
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
        let unsent = std::mem::take(&mut self.entries)
            .into_keys()
            .filter(|cid| !self.refused.contains_key(cid));
        let (count, first) = unsent.fold((0, None), |(count, first), cid| {
            (count + 1, first.or(Some(cid)))
        });
        if let Some(cid) = first {
            self.refused.insert(cid, Refusal::NotSent { cid, count });
        }
        for (cid, pending) in std::mem::take(&mut self.pending) {
            let refusal = match &pending.header {
                Some((header, _)) => Refusal::Incomplete {
                    header: cid,
                    count: header.count,
                    sent: pending.items.len(),
                },
                None => Refusal::Incomplete {
                    header: cid,
                    count: 0,
                    sent: pending.items.len() + pending.waiting.len(),
                },
            };
            self.refused.entry(cid).or_insert(refusal);
        }
        let mut refused: Vec<(Cid, Refusal)> = self.refused.into_iter().collect();
        refused.sort_by_key(|(cid, _)| cid.to_bytes());
        refused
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
