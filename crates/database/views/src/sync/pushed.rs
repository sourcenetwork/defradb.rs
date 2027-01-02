//! A version a peer pushed or broadcast (`defra.view.sync.push`): its blocks
//! checked before anything of it is stored (`defra.view.sync.admission.invalid`,
//! `.header_fits_view`, `.parents_once`), so the receive gate's verdict knows
//! whether it is valid (`defra.view.sync.push.refusal`).

use cid::Cid;
use datastore::NamespaceView;
use defra_core::block::generate_cid_from_bytes;
use defra_core::view_block::{GroupHeader, GroupShape, ViewItem};

use super::received::ReceivedVersion;
use super::refusal::Refusal;

/// What a push carries of one version: its header's bytes and, unless
/// `deferred`, its items' bytes in output-index order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushedBlocks {
    /// The group header's bytes.
    pub header: Vec<u8>,
    /// The view items' bytes, by output index; empty when deferred.
    pub items: Vec<Vec<u8>>,
    /// Whether the items were left for the receiver to fetch.
    pub deferred: bool,
}

/// A version a build wrote, by the CIDs its blocks are stored under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrittenVersion {
    /// The group header's CID.
    pub header: Cid,
    /// The view items' CIDs, by output index.
    pub items: Box<[Cid]>,
}

/// The blocks of `version`, for its push: its header, and its items until
/// their total passes `budget`, where the push leaves them all out
/// (`defra.view.sync.push.large_version`). `None` when one is not stored.
pub async fn version_blocks(
    blockstore: &NamespaceView,
    version: &WrittenVersion,
    budget: usize,
) -> crate::error::Result<Option<PushedBlocks>> {
    let Some(header) = blockstore.get(&version.header.to_bytes()).await? else {
        return Ok(None);
    };
    let mut items = Vec::new();
    let mut total = 0;
    for cid in &version.items {
        let Some(item) = blockstore.get(&cid.to_bytes()).await? else {
            return Ok(None);
        };
        total += item.len();
        items.push(item.to_vec());
        if total > budget {
            break;
        }
    }
    Ok(Some(PushedBlocks {
        header: header.to_vec(),
        items,
        deferred: false,
    }))
}

/// A pushed version whose blocks were checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushedVersion {
    /// Its header and every item, ready to admit.
    Whole(ReceivedVersion),
    /// Its header alone; the items are to be fetched.
    HeaderOnly {
        /// The header's CID.
        header_cid: Cid,
        /// The header.
        header: GroupHeader,
    },
}

/// Checks `pushed`, a version of the view definition `definition` whose
/// groups have `shape`: the header is canonical, names its parents once and
/// in order, fits the view and is of `definition`; unless deferred, the
/// items are exactly the ones its output count names, each canonical and of
/// this version at its own index.
pub fn check_pushed(
    pushed: PushedBlocks,
    definition: Cid,
    shape: &GroupShape,
) -> crate::Result<PushedVersion> {
    checked(pushed, definition, shape).map_err(crate::Error::Refused)
}

fn checked(
    pushed: PushedBlocks,
    definition: Cid,
    shape: &GroupShape,
) -> Result<PushedVersion, Box<Refusal>> {
    let PushedBlocks {
        header: header_bytes,
        items,
        deferred,
    } = pushed;
    let header_cid = generate_cid_from_bytes(&header_bytes).map_err(|error| {
        Box::new(Refusal::Header {
            cid: Cid::default(),
            reason: error.to_string(),
        })
    })?;
    let header = GroupHeader::admit(&header_bytes, shape).map_err(|error| {
        Box::new(Refusal::Header {
            cid: header_cid,
            reason: error.to_string(),
        })
    })?;
    if header.view != definition {
        return Err(Box::new(Refusal::HeaderDefinition {
            cid: header_cid,
            found: header.view,
            expected: definition,
        }));
    }
    let grouping_id = header.grouping_id().map_err(|error| {
        Box::new(Refusal::Header {
            cid: header_cid,
            reason: error.to_string(),
        })
    })?;
    if deferred {
        return Ok(PushedVersion::HeaderOnly { header_cid, header });
    }
    if items.len() as u64 != header.count {
        return Err(Box::new(Refusal::Incomplete {
            header: header_cid,
            count: header.count,
            sent: items.len(),
        }));
    }
    let mut checked = Vec::with_capacity(items.len());
    for (index, bytes) in items.into_iter().enumerate() {
        let cid = generate_cid_from_bytes(&bytes).map_err(|error| {
            Box::new(Refusal::Item {
                cid: Cid::default(),
                header: header_cid,
                reason: error.to_string(),
            })
        })?;
        let item = ViewItem::accept(&bytes)
            .and_then(|item| item.check_in_version(&header_cid, &header).map(|()| item))
            .map_err(|error| {
                Box::new(Refusal::Item {
                    cid,
                    header: header_cid,
                    reason: error.to_string(),
                })
            })?;
        if item.index != index as u64 {
            return Err(Box::new(Refusal::Misplaced {
                cid,
                index: index as u32,
            }));
        }
        checked.push((cid, bytes));
    }
    Ok(PushedVersion::Whole(ReceivedVersion {
        header_cid,
        header,
        header_bytes,
        grouping_id,
        items: checked,
    }))
}
