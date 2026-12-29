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
//! (`defra.view.sync.admission.existence`).

use cid::Cid;
use datastore::NamespaceView;
use defra_core::view_block::{GroupHeader, GroupingId};
use storage::corekv::{IterOptions, Key};
use storage::keys::view::{ViewGroupHeadKey, ViewPositionKey};
use storage::merge::head_set::{Set, Write};
use storage::namespace::Namespace;

use super::ancestry::{Found, Headers};
use super::received::ReceivedVersion;
use super::target::live_generations;
use crate::error::{Error, Result};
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
        if admitted {
            blockstore
                .set(&version.header_cid.to_bytes(), &version.header_bytes)
                .await?;
            for (cid, bytes) in &version.items {
                blockstore.set(&cid.to_bytes(), bytes).await?;
            }
        }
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
        version: &ReceivedVersion,
        headers: &mut Headers<'_>,
        tree: &mut TreeEdits,
    ) -> Result<bool> {
        let key = ViewGroupHeadKey::new(self.view, self.generation, self.grouping_id);
        let heads = self.heads(&key).await?;
        let cid = version.header_cid;
        let priority = version.header.priority;
        for head in &heads {
            if head.cid == cid {
                return Ok(false);
            }
            if head.priority > priority
                && headers.is_ancestor(&cid, priority, &head.cid).await? == Found::Yes
            {
                return Ok(false);
            }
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
            items: version.items.iter().map(|(item, _)| *item).collect(),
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

    /// The group's heads, from a validated get of its head key: the decision
    /// to take a version is made on the whole set.
    async fn heads(&self, key: &ViewGroupHeadKey) -> Result<Vec<Head>> {
        let Some(bytes) = self.headstore.get(&key.bytes()).await? else {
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
