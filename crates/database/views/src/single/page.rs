//! One page of a Single view's build: for each of its groups the group
//! version, the group head key and the position keys it serves from, in the
//! transaction the caller gives it (`ViewGroupState`).

use std::ops::Range;

use cid::Cid;
use datastore::NamespaceView;
use defra_core::view_block::GroupHeader;
use storage::corekv::Key;
use storage::keys::view::ViewGroupHeadKey;
use storage::merge::head_set::{Set, Write};
use storage::namespace::Namespace;

use super::group::SourceGroup;
use super::winner::{choose_head, serve_winner, Head, Served};
use crate::error::{Error, Result};
use crate::generation::{self, Generation, PAGE_MAX_BYTES, PAGE_MAX_ROWS};
use crate::sync::PushedBlocks;
use crate::tree::TreeEdits;

/// The pages `groups` are written in: bounded by rows and by bytes as a
/// row page is, a group never split, each page holding at least one group.
pub fn single_pages(groups: &[SourceGroup]) -> Vec<Range<usize>> {
    let mut pages = Vec::new();
    let mut start = 0;
    let mut rows = 0;
    let mut bytes = 0;
    for (index, group) in groups.iter().enumerate() {
        let group_bytes: usize = group.rows.iter().map(Vec::len).sum();
        if index > start
            && (rows + group.rows.len() > PAGE_MAX_ROWS || bytes + group_bytes > PAGE_MAX_BYTES)
        {
            pages.push(start..index);
            start = index;
            rows = 0;
            bytes = 0;
        }
        rows += group.rows.len();
        bytes += group_bytes;
    }
    if start < groups.len() {
        pages.push(start..groups.len());
    }
    pages
}

/// Writes `groups` into `generation`, the build of view `name` (`view`)
/// that must still be running: each group's version, its head key, the
/// position keys of the version it serves, and the generation's
/// view-level tree edited to match, when it keeps one. A Single view writes
/// no cache rows: its reads come from the position keys.
///
/// When the view serves another generation of the same definition, a group
/// whose current head has the member root the build computes keeps that
/// head, writing no version; any other group's version follows its current
/// heads. Otherwise each version is a root.
///
/// Returns the versions it wrote, for the push after the page commits
/// (`defra.view.sync.push`); a group that kept its head wrote none.
pub async fn write_single_page(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    name: &str,
    generation: u64,
    groups: &[SourceGroup],
) -> Result<Vec<PushedBlocks>> {
    let record = generation::building_record(headstore, view, name, generation).await?;
    let Some(building) = record.building.as_ref() else {
        return Ok(Vec::new());
    };
    let definition = view_cid(building)?;
    let earlier = record
        .serving
        .as_ref()
        .filter(|serving| serving.version_id == building.version_id && serving.id != generation)
        .map(|serving| serving.id);
    let blockstore = headstore.sibling(Namespace::Blockstore);
    let target = Target {
        headstore,
        datastore,
        blockstore: &blockstore,
        view,
        generation,
        earlier,
        definition,
    };
    let mut tree = TreeEdits::new();
    let mut written = Vec::new();
    for group in groups {
        if let Some(version) = Box::pin(target.write_group(group, &mut tree)).await? {
            written.push(version);
        }
    }
    tree.apply(headstore, view, generation).await?;
    Ok(written)
}

/// Where a page's groups go: the generation the build fills, and the one of
/// the same definition the view serves, whose heads a version follows.
struct Target<'stores> {
    headstore: &'stores NamespaceView,
    datastore: &'stores NamespaceView,
    blockstore: &'stores NamespaceView,
    view: u32,
    generation: u64,
    earlier: Option<u64>,
    definition: Cid,
    group: &SourceGroup,
) -> Result<()> {
    let grouping_id = group.grouping_id();
    let members = group.member_tree().await?;
    let current = match earlier {
        Some(earlier) => {
            current_heads(
                headstore,
                blockstore,
                &ViewGroupHeadKey::new(view, earlier, grouping_id),
            )
            .await?
        }
        None => Vec::new(),
    };
    let mut write = Write::default();
    if current.iter().any(|head| head.root == members.root) {
        for head in &current {
            write.add(&head.cid.to_bytes(), head.priority);
        }
    } else {
        let parents: Vec<(Cid, u64)> = current
            .iter()
            .map(|head| (head.cid, head.priority))
            .collect();
        let version = group.version(definition, members, &parents)?;
        for (cid, bytes) in &version.blocks {
            blockstore.set(&cid.to_bytes(), bytes).await?;
        }
        write.add(&version.header_cid.to_bytes(), version.priority);
    }
    let key = ViewGroupHeadKey::new(view, generation, grouping_id);
    headstore.merge(&key.bytes(), &write.operand()).await?;
    Ok(())
}

impl Target<'_> {
    /// Writes one group: its version or the heads it keeps, then the
    /// serving-the-winner step. The generation is new to the build and holds
    /// no heads for the group yet, so the step starts from serving nothing.
    /// Returns the version it wrote, if it wrote one.
    async fn write_group(
        &self,
        group: &SourceGroup,
        tree: &mut TreeEdits,
    ) -> Result<Option<PushedBlocks>> {
        let grouping_id = group.grouping_id().0;
        let members = group.member_tree().await?;
        let current = match self.earlier {
            Some(earlier) => {
                current_heads(
                    self.headstore,
                    self.blockstore,
                    &ViewGroupHeadKey::new(self.view, earlier, grouping_id),
                )
                .await?
            }
            None => Vec::new(),
        };
        let mut write = Write::default();
        let mut written = None;
        let served = if current.iter().any(|head| head.root == members.root) {
            for head in &current {
                write.add(&head.cid.to_bytes(), head.priority);
            }
            let winner = choose_head(&current).expect("a kept head set has a head");
            if winner.root != members.root {
                return Err(Error::UnknownWinnerOutputs(winner.cid));
            }
            Served {
                head: winner.cid,
                items: group
                    .items(winner.cid, self.definition)?
                    .into_iter()
                    .map(|(cid, _)| cid)
                    .collect(),
            }
        } else {
            let parents: Vec<(Cid, u64)> = current
                .iter()
                .map(|head| (head.cid, head.priority))
                .collect();
            let version = group.version(self.definition, members, &parents)?;
            for (cid, bytes) in &version.blocks {
                self.blockstore.set(&cid.to_bytes(), bytes).await?;
            }
            write.add(&version.header_cid.to_bytes(), version.priority);
            written = Some(version.pushed());
            Served {
                head: version.header_cid,
                items: version.items,
            }
        };
        let key = ViewGroupHeadKey::new(self.view, self.generation, grouping_id);
        self.headstore.merge(&key.bytes(), &write.operand()).await?;
        serve_winner(
            self.headstore,
            self.datastore,
            self.view,
            self.generation,
            grouping_id,
            None,
            Some(&served),
            tree,
        )
        .await?;
        Ok(written)
    }
}

/// The heads the group head key `key` holds, read with a validated get:
/// the version this build writes is decided on them.
async fn current_heads(
    headstore: &NamespaceView,
    blockstore: &NamespaceView,
    key: &ViewGroupHeadKey,
) -> Result<Vec<Head>> {
    let Some(bytes) = headstore.get(&key.bytes()).await? else {
        return Ok(Vec::new());
    };
    let set = Set::read(&bytes).ok_or_else(|| Error::CorruptGroupHead(key.to_string()))?;
    let mut heads = Vec::new();
    for (name, priority) in set.live() {
        let cid = Cid::try_from(name).map_err(|_| Error::CorruptGroupHead(key.to_string()))?;
        let header = blockstore
            .get(&cid.to_bytes())
            .await?
            .ok_or(Error::MissingGroupHeader(cid))?;
        let header = GroupHeader::decode(&header)?;
        heads.push(Head {
            cid,
            priority,
            root: header.root,
        });
    }
    Ok(heads)
}

/// The CID of the view definition a generation holds output of.
fn view_cid(generation: &Generation) -> Result<Cid> {
    Cid::try_from(generation.version_id.as_str())
        .map_err(|_| Error::ViewDefinitionCid(generation.version_id.clone()))
}
