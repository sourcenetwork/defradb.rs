//! The responder's side of a deferred group fetch (`ViewSyncMessages`'
//! `GroupReply` and `pageOf`, `ViewPush`'s `Page`): a page of the items its
//! position keys serve for one group now, from an output index on, and the
//! header CID of the version they are of, which need not be the one asked
//! for: the group may have moved on.

use cid::Cid;
use datastore::NamespaceView;
use defra_core::view_block::ViewItem;
use storage::corekv::{IterOptions, Key};
use storage::keys::view::{GroupingIdBytes, ViewGenerationKey, ViewPositionKey};
use storage::namespace::Namespace;

use crate::error::{Error, Result};
use crate::generation::GenerationRecord;

/// One page of a group's items, as the serving generation holds them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupPage {
    /// The header CID of the version the group's positions serve now.
    pub header: Cid,
    /// The definition that version is of.
    pub definition: Cid,
    /// Item CIDs and their blocks, in output-index order, from the index
    /// asked for.
    pub items: Vec<(Cid, Vec<u8>)>,
    /// The output index to ask from next, or `None` at the end.
    pub next: Option<u32>,
}

/// The page of the group `grouping_id` of the view `view` from output index
/// `from`, from snapshot reads: always the first item there, then as many
/// whole items as fit `budget` bytes, counting each item's CID and block.
/// `None` when the node serves no generation of the view, or the group has
/// no version there.
pub async fn group_page(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    grouping_id: GroupingIdBytes,
    from: u32,
    budget: usize,
) -> Result<Option<GroupPage>> {
    let record = match headstore
        .get_parts(&ViewGenerationKey::new(view).bytes(), &[])
        .await?
    {
        Some(bytes) => GenerationRecord::decode(&bytes)?,
        None => return Ok(None),
    };
    let Some(serving) = record.serving else {
        return Ok(None);
    };
    let definition = Cid::try_from(serving.version_id.as_str())
        .map_err(|_| Error::ViewDefinitionCid(serving.version_id.clone()))?;
    let blockstore = headstore.sibling(Namespace::Blockstore);
    let opts = IterOptions::new()
        .with_prefix(ViewPositionKey::group_prefix(
            view,
            serving.id,
            &grouping_id,
        ))
        .with_start(ViewPositionKey::new(view, serving.id, grouping_id, from).bytes())
        .with_validation(false);
    let mut iter = datastore.iterator(opts).await?;
    let mut header = None;
    let mut items = Vec::new();
    let mut bytes = 0usize;
    let mut next = None;
    while let Some(pair) = iter.next().await? {
        let key = ViewPositionKey::parse(&pair.key).ok_or_else(|| {
            Error::CorruptPosition(String::from_utf8_lossy(&pair.key).into_owned())
        })?;
        let cid = Cid::try_from(pair.value.as_ref())
            .map_err(|_| Error::CorruptPosition(key.to_string()))?;
        if key.is_empty_group() {
            header.get_or_insert(cid);
            break;
        }
        let block = blockstore
            .get(&cid.to_bytes())
            .await?
            .ok_or(Error::MissingViewItem(cid))?
            .to_vec();
        if header.is_none() {
            header = Some(ViewItem::decode(&block)?.group);
        }
        let size = cid.to_bytes().len() + block.len();
        if !items.is_empty() && bytes + size > budget {
            next = Some(key.output_index);
            break;
        }
        bytes += size;
        items.push((cid, block));
    }
    iter.close().await?;
    if header.is_none() && from > 0 {
        let first = ViewPositionKey::new(view, serving.id, grouping_id, 0).bytes();
        if let Some(value) = datastore.get_parts(&first, &[]).await? {
            let cid = Cid::try_from(value.as_ref()).map_err(|_| {
                Error::CorruptPosition(String::from_utf8_lossy(&first).into_owned())
            })?;
            header = Some(item_header(&blockstore, &cid).await?);
        }
    }
    Ok(header.map(|header| GroupPage {
        header,
        definition,
        items,
        next,
    }))
}

/// The header CID the item `cid` names.
async fn item_header(blockstore: &NamespaceView, cid: &Cid) -> Result<Cid> {
    let block = blockstore
        .get(&cid.to_bytes())
        .await?
        .ok_or(Error::MissingViewItem(*cid))?;
    Ok(ViewItem::decode(&block)?.group)
}
