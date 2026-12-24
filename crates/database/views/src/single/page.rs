//! One page of a Single view's build: the page's cache rows, and for each of
//! its groups the group version and the group head key, in the transaction
//! the caller gives it (`ViewGroupState`).

use std::ops::Range;

use cid::Cid;
use datastore::NamespaceView;
use defra_core::view_block::GroupHeader;
use storage::corekv::Key;
use storage::keys::view::ViewGroupHeadKey;
use storage::merge::head_set::{Set, Write};
use storage::namespace::Namespace;

use super::group::SourceGroup;
use crate::error::{Error, Result};
use crate::generation::{self, read_record, Generation, PAGE_MAX_BYTES, PAGE_MAX_ROWS};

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
/// that must still be running: their rows into the cache from position
/// `first` on, and each group's version and head key.
///
/// When the view serves another generation of the same definition, a group
/// whose current head has the member root the build computes keeps that
/// head, writing no version; any other group's version follows its current
/// heads. Otherwise each version is a root.
pub async fn write_single_page(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    name: &str,
    generation: u64,
    first: u64,
    groups: &[SourceGroup],
) -> Result<()> {
    let rows: Vec<Vec<u8>> = groups
        .iter()
        .flat_map(|group| group.rows.iter().cloned())
        .collect();
    Box::pin(generation::write_page(
        headstore, datastore, view, name, generation, first, &rows,
    ))
    .await?;
    let record = read_record(headstore, view).await?;
    let Some(building) = record.building.filter(|building| building.id == generation) else {
        return Ok(());
    };
    let definition = view_cid(&building)?;
    let earlier = record
        .serving
        .filter(|serving| serving.version_id == building.version_id && serving.id != generation)
        .map(|serving| serving.id);
    let blockstore = headstore.sibling(Namespace::Blockstore);
    for group in groups {
        Box::pin(write_group(
            headstore,
            &blockstore,
            view,
            generation,
            earlier,
            definition,
            group,
        ))
        .await?;
    }
    Ok(())
}

async fn write_group(
    headstore: &NamespaceView,
    blockstore: &NamespaceView,
    view: u32,
    generation: u64,
    earlier: Option<u64>,
    definition: Cid,
    group: &SourceGroup,
) -> Result<()> {
    let grouping_id = group.grouping_id().0;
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

/// One current head of a group: its header's CID, priority and member root.
struct Head {
    cid: Cid,
    priority: u64,
    root: Option<Cid>,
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
