//! Whether one version of a group follows another, walked over the group
//! headers this node holds and those a pull fetched
//! (`defra.view.sync.admission.ancestry_fetch`, `ViewPull`'s `Walk` =
//! "Fetch" and `OnMissing` = "Compete").
//!
//! A walk from a version down its parents stops below the priority of the
//! version it looks for: a parent's priority is below its child's, so
//! nothing under that line can be it. A header the walk needs that is
//! neither local nor fetched is missing: the walk reports it, so the caller
//! can fetch it at the network edge before the admission transaction, and
//! an admission that still lacks it compares without it. A walk looks at a
//! limited number of parents too, and past it finds nothing more
//! (`defra.view.sync.admission.comparison_limit`, `ViewHistoryLimits`), and it
//! follows no header of another group
//! (`defra.view.sync.admission.history_of_group`).

use cid::Cid;
use datastore::NamespaceView;
use defra_core::view_block::GroupHeader;
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use storage::corekv::Key;
use storage::keys::view::ViewGroupHeadKey;
use storage::merge::head_set::Set;
use storage::namespace::Namespace;
use workers::Budget;

use super::target::live_generations;
use crate::error::{Error, Result};

/// The most parents the walks of one comparison look at, a header without any
/// counting as one, past which the rest of the history counts as missing. Those
/// of the header that reaches it are still looked at.
const MAX_LOOKED_AT: usize = 2_000;

/// How many parents walks look at between yields to the worker's other tasks.
const LOOKS_PER_SLICE: u32 = 1_024;

/// The group headers a walk reads: those given, then the blockstore's.
pub struct Headers<'stores> {
    blockstore: &'stores NamespaceView,
    given: RapidHashMap<Cid, GroupHeader>,
    read: RapidHashMap<Cid, Option<GroupHeader>>,
    /// The parents this comparison has looked at.
    looked_at: usize,
    slice: Budget,
}

/// What a walk found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// The version looked for is an ancestor.
    Yes,
    /// It is not, as far as the headers the walk needed say.
    No {
        /// Headers the walk needed and could not read.
        missing: Vec<Cid>,
    },
}

impl<'stores> Headers<'stores> {
    /// The headers of `given`, then `blockstore`'s.
    pub fn new<I>(blockstore: &'stores NamespaceView, given: I) -> Self
    where
        I: IntoIterator<Item = (Cid, GroupHeader)>,
    {
        Self {
            blockstore,
            given: given.into_iter().collect(),
            read: RapidHashMap::new(),
            looked_at: 0,
            slice: Budget::new(LOOKS_PER_SLICE),
        }
    }

    /// Starts the comparison of one version with its group's heads in one
    /// generation: it looks at up to `MAX_LOOKED_AT` parents of its own, and
    /// what the last one read is let go.
    pub fn start_comparison(&mut self) {
        self.read = RapidHashMap::new();
        self.looked_at = 0;
    }

    /// The header `cid` names, if it is given or local. A local block that
    /// is not a header counts as missing.
    pub async fn header(&mut self, cid: &Cid) -> Result<Option<GroupHeader>> {
        if let Some(header) = self.given.get(cid) {
            return Ok(Some(header.clone()));
        }
        if let Some(header) = self.read.get(cid) {
            return Ok(header.clone());
        }
        let header = self
            .blockstore
            .get(&cid.to_bytes())
            .await?
            .and_then(|bytes| GroupHeader::decode(&bytes).ok());
        self.read.insert(*cid, header.clone());
        Ok(header)
    }

    /// Whether `ancestor`, at priority `priority`, is an ancestor of the
    /// version `of`, as far as this comparison may still look. A header of
    /// another group than `of`'s names nothing of its history.
    pub async fn is_ancestor(&mut self, ancestor: &Cid, priority: u64, of: &Cid) -> Result<Found> {
        let mut missing = Vec::new();
        let mut seen = RapidHashSet::new();
        let mut next = vec![*of];
        let mut group = None;
        while let Some(cid) = next.pop() {
            if self.looked_at >= MAX_LOOKED_AT {
                break;
            }
            let Some(header) = self.header(&cid).await? else {
                missing.push(cid);
                continue;
            };
            let (kind, key) = group.get_or_insert_with(|| (header.kind, header.key.clone()));
            if header.kind != *kind || header.key != *key {
                self.looked_at += 1;
                continue;
            }
            let looks = header.parents.len().max(1);
            self.looked_at += looks;
            self.slice
                .spend(u32::try_from(looks).unwrap_or(u32::MAX))
                .await;
            for parent in header.parents {
                if parent == *ancestor {
                    return Ok(Found::Yes);
                }
                if header.priority.saturating_sub(1) > priority && seen.insert(parent) {
                    next.push(parent);
                }
            }
        }
        Ok(Found::No { missing })
    }
}

/// The headers this node lacks to compare `versions`, each a header and its
/// CID, with their groups'
/// heads in the generations of `definition` that take other nodes'
/// versions, from snapshot reads that
/// decide nothing: the caller fetches them from the peer and asks again,
/// until nothing more can be fetched. `fetched` are the headers fetched so
/// far.
pub async fn missing_ancestors(
    headstore: &NamespaceView,
    view: u32,
    definition: &str,
    versions: &[(Cid, GroupHeader)],
    fetched: &[(Cid, GroupHeader)],
) -> Result<Vec<Cid>> {
    let generations = live_generations(headstore, view, definition, false).await?;
    let blockstore = headstore.sibling(Namespace::Blockstore);
    let given = versions.iter().chain(fetched).cloned();
    let mut headers = Headers::new(&blockstore, given);
    let mut missing = RapidHashSet::new();
    for (cid, header) in versions {
        let grouping_id = header
            .grouping_id()
            .map_err(|error| Error::CorruptGroupHead(format!("{cid}: {error}")))?;
        for generation in &generations {
            let key = ViewGroupHeadKey::new(view, *generation, grouping_id);
            let Some(bytes) = headstore.get_parts(&key.bytes(), &[]).await? else {
                continue;
            };
            let Some(set) = Set::read(&bytes) else {
                continue;
            };
            let heads: Vec<(Cid, u64)> = set
                .live()
                .filter_map(|(name, priority)| Some((Cid::try_from(name).ok()?, priority)))
                .collect();
            let priority = header.priority;
            headers.start_comparison();
            for (head, head_priority) in heads {
                let found = if head_priority > priority {
                    headers.is_ancestor(cid, priority, &head).await?
                } else if head_priority < priority {
                    headers.is_ancestor(&head, head_priority, cid).await?
                } else {
                    continue;
                };
                if let Found::No { missing: lacked } = found {
                    missing.extend(lacked);
                }
            }
        }
    }
    let mut missing: Vec<Cid> = missing.into_iter().collect();
    missing.sort_by_key(Cid::to_bytes);
    Ok(missing)
}
