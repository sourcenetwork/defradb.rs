//! Admitting received versions (`defra.view.sync.admission`, `ViewPull`'s
//! `AdmitInto`): in one transaction, each whole version is compared with its
//! group's heads in the generations of its definition that take other
//! nodes' versions, the serving one and the one being built
//! (`defra.view.sync.admission.every_generation`,
//! `defra.view.sync.admission.maintained_refusal`), and becomes a head where
//! it is new: the heads it follows stop being
//! heads, and when it wins, the group's positions serve it. A version that
//! is a head already, or an ancestor of one, changes nothing there, so an
//! old version never brings back superseded output
//! (`defra.view.sync.admission.existence`). Its header is stored either way,
//! and it leaves `Staged`: a staging marker it had goes with its item keys
//! (`ViewPush`'s `Arrive` and `Admit`, `ViewStagedDrop`'s `AfterAdmission`).
//!
//! A pulled or pushed version brings its items' bytes. A staged one has them
//! in the blockstore already, so its admission writes none of them.

use cid::Cid;
use datastore::NamespaceView;
use defra_core::view_block::{GroupHeader, GroupingId};
use storage::corekv::{IterOptions, Key};
use storage::keys::view::{ViewGenerationKey, ViewGroupHeadKey, ViewPositionKey};
use storage::merge::head_set::{Set, Write};
use storage::namespace::Namespace;

use super::ancestry::{Found, Headers};
use super::received::ReceivedVersion;
use super::staging::{still_staged, unstage, Staged};
use super::target::live_generations;
use crate::error::{Error, Result};
use crate::generation::GenerationRecord;
use crate::single::{choose_head, serve_winner, Head, Served};
use crate::tree::TreeEdits;

/// What admitting one version did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admitted {
    /// It became a head in at least one generation.
    New,
    /// Every generation of its definition that takes other nodes' versions
    /// already held it or a version that follows it.
    Superseded,
    /// No generation of its definition takes other nodes' versions: none is
    /// live any more, this node maintains the view, or the view no longer
    /// syncs here.
    NoGeneration,
}

/// Admits `versions`, received for the view definition `definition` of the
/// view `view`, in the caller's transaction, with `ancestors` the headers
/// fetched to compare them (stored, headers only). The generation record is
/// read with a validated get, so a switch, activation or truncate that
/// commits first aborts the admission and its re-run decides again.
pub async fn admit_versions(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    definition: &str,
    versions: &[ReceivedVersion],
    ancestors: &[(Cid, Vec<u8>)],
) -> Result<Vec<Admitted>> {
    let candidates: Vec<Candidate<'_>> = versions
        .iter()
        .map(|version| Candidate {
            header_cid: version.header_cid,
            header: &version.header,
            header_bytes: &version.header_bytes,
            grouping_id: version.grouping_id,
            items: Items::Sent(&version.items),
        })
        .collect();
    admit_candidates(
        headstore,
        datastore,
        view,
        definition,
        &candidates,
        ancestors,
    )
    .await
}

/// Admits `staged`, a staged version seen whole, from the item blocks stored
/// for it, in the caller's transaction, with `ancestors` the headers fetched
/// to compare it. Its marker is read again with a validated get: `None`, and
/// nothing admitted, when it is no longer the one `staged` was read under,
/// since its blocks may be gone (`ViewStagedDrop`'s `AdmitStaged`) or it is
/// not whole.
pub async fn admit_staged(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    staged: &Staged,
    ancestors: &[(Cid, Vec<u8>)],
) -> Result<Option<Admitted>> {
    if !staged.is_whole() || !still_staged(datastore, staged).await? {
        return Ok(None);
    }
    let candidate = Candidate {
        header_cid: staged.header_cid,
        header: &staged.header,
        header_bytes: &staged.marker.header,
        grouping_id: staged
            .header
            .grouping_id()
            .map_err(|error| Error::CorruptGroupHead(format!("{}: {error}", staged.header_cid)))?,
        items: Items::Stored(staged),
    };
    let outcomes = admit_candidates(
        headstore,
        datastore,
        staged.view,
        &staged.header.view.to_string(),
        &[candidate],
        ancestors,
    )
    .await?;
    Ok(outcomes.first().copied())
}

/// A version being admitted.
struct Candidate<'version> {
    header_cid: Cid,
    header: &'version GroupHeader,
    header_bytes: &'version [u8],
    grouping_id: GroupingId,
    items: Items<'version>,
}

/// Where a version's items are.
enum Items<'version> {
    /// They came with it, by output index: each CID and its bytes.
    Sent(&'version [(Cid, Vec<u8>)]),
    /// Their blocks are stored.
    Stored(&'version Staged),
}

impl Items<'_> {
    /// Their CIDs, by output index.
    fn cids(&self) -> Vec<Cid> {
        match self {
            Items::Sent(items) => items.iter().map(|(cid, _)| *cid).collect(),
            Items::Stored(staged) => staged.items.values().copied().collect(),
        }
    }
}

async fn admit_candidates(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    definition: &str,
    versions: &[Candidate<'_>],
    ancestors: &[(Cid, Vec<u8>)],
) -> Result<Vec<Admitted>> {
    let generations = live_generations(headstore, view, definition, true).await?;
    if generations.is_empty() {
        return Ok(vec![Admitted::NoGeneration; versions.len()]);
    }
    let blockstore = headstore.sibling(Namespace::Blockstore);
    let given = versions
        .iter()
        .map(|version| (version.header_cid, version.header.clone()))
        .chain(
            ancestors
                .iter()
                .filter_map(|(cid, bytes)| Some((*cid, GroupHeader::decode(bytes).ok()?))),
        );
    let mut headers = Headers::new(&blockstore, given);
    let mut edits: Vec<TreeEdits> = generations.iter().map(|_| TreeEdits::new()).collect();
    let mut outcomes = Vec::with_capacity(versions.len());
    for version in versions {
        let mut admitted = false;
        for (generation, tree) in generations.iter().zip(edits.iter_mut()) {
            let group = Group {
                headstore,
                datastore,
                view,
                generation: *generation,
                grouping_id: version.grouping_id,
            };
            admitted |= Box::pin(group.admit(version, &mut headers, tree)).await?;
        }
        blockstore
            .set(&version.header_cid.to_bytes(), version.header_bytes)
            .await?;
        if let (true, Items::Sent(items)) = (admitted, &version.items) {
            for (cid, bytes) in *items {
                blockstore.set(&cid.to_bytes(), bytes).await?;
            }
        }
        unstage(datastore, view, version.header_cid, version.header.count).await?;
        outcomes.push(if admitted {
            Admitted::New
        } else {
            Admitted::Superseded
        });
    }
    for (cid, bytes) in ancestors {
        blockstore.set(&cid.to_bytes(), bytes).await?;
    }
    for (generation, tree) in generations.into_iter().zip(edits) {
        tree.apply(headstore, view, generation).await?;
    }
    Ok(outcomes)
}

/// Whether `heads` already hold the version `cid` at `priority`: one of them
/// is it, or follows it.
async fn holds(
    heads: &[Head],
    cid: &Cid,
    priority: u64,
    headers: &mut Headers<'_>,
) -> Result<bool> {
    for head in heads {
        if head.cid == *cid {
            return Ok(true);
        }
        if head.priority > priority
            && headers.is_ancestor(cid, priority, &head.cid).await? == Found::Yes
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the version `header_cid` of the view definition `definition` of
/// the view `view` is held already in every live generation of its
/// definition, as a head or an ancestor of one
/// (`defra.view.sync.admission.staged_reclaim`'s ancestor case), from reads
/// that decide nothing; `None` when no generation of its definition is live.
pub async fn held_everywhere(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    definition: &str,
    header_cid: Cid,
    header: &GroupHeader,
) -> Result<Option<bool>> {
    let generations = live_generations(headstore, view, definition, false).await?;
    if generations.is_empty() {
        return Ok(None);
    }
    let grouping_id = header
        .grouping_id()
        .map_err(|error| Error::CorruptGroupHead(format!("{header_cid}: {error}")))?;
    let blockstore = headstore.sibling(Namespace::Blockstore);
    let mut headers = Headers::new(&blockstore, [(header_cid, header.clone())]);
    for generation in generations {
        let group = Group {
            headstore,
            datastore,
            view,
            generation,
            grouping_id,
        };
        let key = ViewGroupHeadKey::new(view, generation, grouping_id);
        let heads = group.heads(&key, false).await?;
        if !holds(&heads, &header_cid, header.priority, &mut headers).await? {
            return Ok(Some(false));
        }
    }
    Ok(Some(true))
}

/// Whether the version `header_cid`, whose header is `header`, is a head of
/// its group in any output of its definition this node serves or builds,
/// whoever fills it, from reads that decide nothing: its item blocks are then
/// that output's. One that becomes a head later puts its blocks, which the
/// transaction deleting them conflicts with (`ViewStagedDrop`'s `PageRead`
/// and `Refused`).
pub(super) async fn is_head_anywhere(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    header_cid: Cid,
    header: &GroupHeader,
) -> Result<bool> {
    let grouping_id = header
        .grouping_id()
        .map_err(|error| Error::CorruptGroupHead(format!("{header_cid}: {error}")))?;
    let definition = header.view.to_string();
    let record = match headstore
        .get_parts(&ViewGenerationKey::new(view).bytes(), &[])
        .await?
    {
        Some(bytes) => GenerationRecord::decode(&bytes)?,
        None => return Ok(false),
    };
    for generation in [record.serving, record.building]
        .into_iter()
        .flatten()
        .filter(|generation| generation.version_id == definition)
    {
        let group = Group {
            headstore,
            datastore,
            view,
            generation: generation.id,
            grouping_id,
        };
        let key = ViewGroupHeadKey::new(view, generation.id, grouping_id);
        let heads = group.heads(&key, false).await?;
        if heads.iter().any(|head| head.cid == header_cid) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// One group of one generation.
struct Group<'stores> {
    headstore: &'stores NamespaceView,
    datastore: &'stores NamespaceView,
    view: u32,
    generation: u64,
    grouping_id: GroupingId,
}

impl Group<'_> {
    /// Takes `version` into the group's heads if it is new to them; returns
    /// whether it did.
    async fn admit(
        &self,
        version: &Candidate<'_>,
        headers: &mut Headers<'_>,
        tree: &mut TreeEdits,
    ) -> Result<bool> {
        let key = ViewGroupHeadKey::new(self.view, self.generation, self.grouping_id);
        let heads = self.heads(&key, true).await?;
        let cid = version.header_cid;
        let priority = version.header.priority;
        if holds(&heads, &cid, priority, headers).await? {
            return Ok(false);
        }
        let mut write = Write::default();
        write.add(&cid.to_bytes(), priority);
        let mut kept = Vec::with_capacity(heads.len() + 1);
        for head in &heads {
            if head.priority < priority
                && headers.is_ancestor(&head.cid, head.priority, &cid).await? == Found::Yes
            {
                write.supersede(&head.cid.to_bytes());
            } else {
                kept.push(head.clone());
            }
        }
        kept.push(Head {
            cid,
            priority,
            root: version.header.root,
        });
        self.headstore.merge(&key.bytes(), &write.operand()).await?;
        let old = choose_head(&heads).map(|head| head.cid);
        let new = choose_head(&kept).map(|head| head.cid);
        if new != Some(cid) {
            return Ok(true);
        }
        let old = match old {
            Some(head) => Some(self.served(head).await?),
            None => None,
        };
        let served = Served {
            head: cid,
            items: version.items.cids(),
        };
        serve_winner(
            self.headstore,
            self.datastore,
            self.view,
            self.generation,
            self.grouping_id,
            old.as_ref(),
            Some(&served),
            tree,
        )
        .await?;
        Ok(true)
    }

    /// The group's heads. With `validated`, from a validated get of its head
    /// key, as the decision to take a version is made on the whole set;
    /// otherwise from a read that decides nothing.
    async fn heads(&self, key: &ViewGroupHeadKey, validated: bool) -> Result<Vec<Head>> {
        let bytes = if validated {
            self.headstore.get(&key.bytes()).await?
        } else {
            self.headstore.get_parts(&key.bytes(), &[]).await?
        };
        let Some(bytes) = bytes else {
            return Ok(Vec::new());
        };
        let set = Set::read(&bytes).ok_or_else(|| Error::CorruptGroupHead(key.to_string()))?;
        set.live()
            .map(|(name, priority)| {
                let cid =
                    Cid::try_from(name).map_err(|_| Error::CorruptGroupHead(key.to_string()))?;
                Ok(Head {
                    cid,
                    priority,
                    root: None,
                })
            })
            .collect()
    }

    /// What the group's positions serve now, `head` being the winner they
    /// were written for. The positions move only with the head key, which
    /// this transaction read validated, so the scan decides nothing more.
    async fn served(&self, head: Cid) -> Result<Served> {
        let opts = IterOptions::new()
            .with_prefix(ViewPositionKey::group_prefix(
                self.view,
                self.generation,
                &self.grouping_id,
            ))
            .with_validation(false);
        let mut iter = self.datastore.iterator(opts).await?;
        let mut items = Vec::new();
        let mut empty = false;
        while let Some(pair) = iter.next().await? {
            let key = ViewPositionKey::parse(&pair.key).ok_or_else(|| {
                Error::CorruptPosition(String::from_utf8_lossy(&pair.key).into_owned())
            })?;
            if key.is_empty_group() {
                empty = true;
                continue;
            }
            let item = Cid::try_from(pair.value.as_ref())
                .map_err(|_| Error::CorruptPosition(key.to_string()))?;
            items.push(item);
        }
        iter.close().await?;
        if empty {
            items.clear();
        }
        Ok(Served { head, items })
    }
}
