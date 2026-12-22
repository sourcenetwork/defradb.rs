//! Staged versions (`defra.view.sync.admission.complete`,
//! `.staged_reclaim`, `ViewPush`'s staging): a version pushed with its
//! header alone is kept under a marker `d/vt/[view]/[header CID]`, which
//! names the peer bringing it in and holds its header, and each item fetched
//! for it is kept under the marker as `d/vt/[view]/[header CID]/[index]`.
//! Nothing of a staged version is in the blockstore: its header and items
//! reach it only when it is admitted, in the transaction that deletes the
//! marker and its items, so a staged version is never served and a version
//! dropped leaves nothing behind.

use std::collections::BTreeMap;

use cid::Cid;
use datastore::NamespaceView;
use defra_core::block::generate_cid_from_bytes;
use defra_core::view_block::{GroupHeader, ViewItem};
use storage::corekv::{IterOptions, Key};
use storage::keys::view::ViewStagingKey;

use super::received::ReceivedVersion;
use crate::error::{Error, Result};

/// What a marker holds: the view's collection ID, which peers name it by,
/// the peer that brings the version in, and the version's header bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedMarker {
    /// The view's collection ID.
    pub collection: String,
    /// The peer the version's items are fetched from first: its pusher.
    pub peer: String,
    /// The version's header bytes.
    pub header: Vec<u8>,
}

impl StagedMarker {
    /// The marker's value: the collection ID and the peer, each after its
    /// length as two big-endian bytes, then the header.
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes =
            Vec::with_capacity(4 + self.collection.len() + self.peer.len() + self.header.len());
        for text in [&self.collection, &self.peer] {
            let text = text.as_bytes();
            let len = u16::try_from(text.len()).unwrap_or(u16::MAX);
            bytes.extend_from_slice(&len.to_be_bytes());
            bytes.extend_from_slice(&text[..usize::from(len)]);
        }
        bytes.extend_from_slice(&self.header);
        bytes
    }

    /// Reads back what [`StagedMarker::encode`] wrote.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (collection, rest) = read_text(bytes)?;
        let (peer, rest) = read_text(rest)?;
        Some(Self {
            collection,
            peer,
            header: rest.to_vec(),
        })
    }
}

/// A text after its length as two big-endian bytes, and what follows it.
fn read_text(bytes: &[u8]) -> Option<(String, &[u8])> {
    let (len, rest) = bytes.split_first_chunk::<2>()?;
    let len = usize::from(u16::from_be_bytes(*len));
    let text = std::str::from_utf8(rest.get(..len)?).ok()?.to_owned();
    Some((text, &rest[len..]))
}

/// A staged version as the store holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Staged {
    /// The view's short ID.
    pub view: u32,
    /// The header's CID.
    pub header_cid: Cid,
    /// The header.
    pub header: GroupHeader,
    /// What the marker holds.
    pub marker: StagedMarker,
    /// The items fetched so far, by output index: each CID and its bytes.
    pub items: BTreeMap<u32, (Cid, Vec<u8>)>,
}

impl Staged {
    /// The next output index to fetch: the first one not held.
    pub fn next_index(&self) -> u32 {
        (0..)
            .find(|index| !self.items.contains_key(index))
            .unwrap_or(u32::MAX)
    }

    /// Whether every item the header's output count names is held
    /// (`ViewPush`'s `Admit` guard).
    pub fn is_whole(&self) -> bool {
        (0..self.header.count)
            .all(|index| u32::try_from(index).is_ok_and(|index| self.items.contains_key(&index)))
    }

    /// The version, ready to admit, once whole.
    pub fn whole(&self) -> Option<ReceivedVersion> {
        if !self.is_whole() {
            return None;
        }
        let grouping_id = self.header.grouping_id().ok()?.0;
        Some(ReceivedVersion {
            header_cid: self.header_cid,
            header: self.header.clone(),
            header_bytes: self.marker.header.clone(),
            grouping_id,
            items: self.items.values().cloned().collect(),
        })
    }
}

/// Stages the version `header_cid` of the view `view`, which `marker` says
/// who brings in, with a blind put of its marker. Staging it again keeps the
/// items fetched so far.
pub async fn stage_version(
    datastore: &NamespaceView,
    view: u32,
    header_cid: Cid,
    marker: &StagedMarker,
) -> Result<()> {
    datastore
        .set(
            &ViewStagingKey::marker(view, header_cid).bytes(),
            &marker.encode(),
        )
        .await?;
    Ok(())
}

/// Records `items`, each an output index and its item's bytes, under the
/// marker of the staged version `header_cid` of the view `view`, which must
/// still be staged: the marker is read with a validated get, so a drop that
/// commits first aborts the record, and its re-run records nothing
/// (`ViewPush`'s `INV_ItemsAccounted`). Returns whether it recorded them.
pub async fn record_staged_items(
    datastore: &NamespaceView,
    view: u32,
    header_cid: Cid,
    items: &[(u32, Vec<u8>)],
) -> Result<bool> {
    let marker = ViewStagingKey::marker(view, header_cid);
    if datastore.get(&marker.bytes()).await?.is_none() {
        return Ok(false);
    }
    for (index, bytes) in items {
        datastore
            .set(
                &ViewStagingKey::item(view, header_cid, *index).bytes(),
                bytes,
            )
            .await?;
    }
    Ok(true)
}

/// The staged version `header_cid` of the view `view`, with every item
/// fetched for it, from reads that decide nothing; `None` when it is not
/// staged.
pub async fn staged_version(
    datastore: &NamespaceView,
    view: u32,
    header_cid: Cid,
) -> Result<Option<Staged>> {
    let key = ViewStagingKey::marker(view, header_cid);
    let Some(bytes) = datastore.get_parts(&key.bytes(), &[]).await? else {
        return Ok(None);
    };
    let marker = StagedMarker::decode(&bytes).ok_or_else(|| corrupt(&key))?;
    let header = GroupHeader::decode(&marker.header)?;
    let opts = IterOptions::new()
        .with_prefix(ViewStagingKey::items_prefix(view, &header_cid))
        .with_validation(false);
    let mut iter = datastore.iterator(opts).await?;
    let mut items = BTreeMap::new();
    while let Some(pair) = iter.next().await? {
        let key = ViewStagingKey::parse(&pair.key)
            .ok_or_else(|| Error::CorruptStaging(String::from_utf8_lossy(&pair.key).into()))?;
        let Some(index) = key.output_index else {
            continue;
        };
        let cid = generate_cid_from_bytes(&pair.value)?;
        items.insert(index, (cid, pair.value.to_vec()));
    }
    iter.close().await?;
    Ok(Some(Staged {
        view,
        header_cid,
        header,
        marker,
        items,
    }))
}

/// Every version staged for the view `view`, or for every view, with its
/// marker, from reads that decide nothing: what a restart resumes.
pub async fn staged_markers(
    datastore: &NamespaceView,
    view: Option<u32>,
) -> Result<Vec<(u32, Cid, StagedMarker)>> {
    let prefix = match view {
        Some(view) => ViewStagingKey::view_prefix(view),
        None => ViewStagingKey::START.to_vec(),
    };
    let opts = IterOptions::new()
        .with_prefix(prefix)
        .with_validation(false);
    let mut iter = datastore.iterator(opts).await?;
    let mut markers = Vec::new();
    while let Some(pair) = iter.next().await? {
        let Some(key) = ViewStagingKey::parse(&pair.key) else {
            continue;
        };
        if !key.is_marker() {
            continue;
        }
        let marker = StagedMarker::decode(&pair.value).ok_or_else(|| corrupt(&key))?;
        markers.push((key.view_collection, key.header, marker));
    }
    iter.close().await?;
    Ok(markers)
}

/// Drops the staged version `header_cid` of the view `view`: its marker and
/// every item key its header's output count can name, with blind deletes.
/// With `keep_header`, its header goes to the blockstore first, as a
/// version that became an ancestor of an admitted one keeps it.
pub async fn drop_staged(
    datastore: &NamespaceView,
    view: u32,
    staged: &Staged,
    keep_header: bool,
) -> Result<()> {
    if keep_header {
        datastore
            .sibling(storage::namespace::Namespace::Blockstore)
            .set(&staged.header_cid.to_bytes(), &staged.marker.header)
            .await?;
    }
    delete_range(datastore, view, staged.header_cid, staged.header.count).await
}

/// Deletes the marker and items of `version`, if it was staged: a version
/// admitted or held already leaves `Staged`. The marker is read with a read
/// that decides nothing; a marker staged after it is dropped by its own
/// fetch once it finds the version held.
pub(super) async fn unstage(
    datastore: &NamespaceView,
    view: u32,
    version: &ReceivedVersion,
) -> Result<()> {
    let marker = ViewStagingKey::marker(view, version.header_cid);
    if datastore.get_parts(&marker.bytes(), &[]).await?.is_none() {
        return Ok(());
    }
    delete_range(datastore, view, version.header_cid, version.header.count).await
}

async fn delete_range(
    datastore: &NamespaceView,
    view: u32,
    header_cid: Cid,
    count: u64,
) -> Result<()> {
    datastore
        .delete(&ViewStagingKey::marker(view, header_cid).bytes())
        .await?;
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    for index in 0..count {
        datastore
            .delete(&ViewStagingKey::item(view, header_cid, index).bytes())
            .await?;
    }
    Ok(())
}

/// Checks a page of items fetched for the staged version `header_cid`,
/// whose header is `header`, starting at output index `from`: each item's
/// CID is that of its bytes, and it is canonical and of this version at its
/// own index (`defra.view.sync.admission.invalid`). Returns the items as
/// indexes and bytes, or [`Error::InvalidStagedItem`] for the first invalid
/// one.
pub fn check_staged_page(
    header_cid: &Cid,
    header: &GroupHeader,
    from: u32,
    items: Vec<(Cid, Vec<u8>)>,
) -> Result<Vec<(u32, Vec<u8>)>> {
    checked_page(header_cid, header, from, items).map_err(Error::InvalidStagedItem)
}

fn checked_page(
    header_cid: &Cid,
    header: &GroupHeader,
    from: u32,
    items: Vec<(Cid, Vec<u8>)>,
) -> std::result::Result<Vec<(u32, Vec<u8>)>, String> {
    let mut checked = Vec::with_capacity(items.len());
    for (offset, (cid, bytes)) in items.into_iter().enumerate() {
        let index = u32::try_from(offset)
            .ok()
            .and_then(|offset| from.checked_add(offset))
            .ok_or_else(|| format!("item {cid} is past the last output index"))?;
        let computed = generate_cid_from_bytes(&bytes).map_err(|error| error.to_string())?;
        if computed != cid {
            return Err(format!("item {cid} does not match its bytes ({computed})"));
        }
        let item = ViewItem::accept(&bytes).map_err(|error| format!("item {cid}: {error}"))?;
        item.check_in_version(header_cid, header)
            .map_err(|error| format!("item {cid}: {error}"))?;
        if item.index != u64::from(index) {
            return Err(format!(
                "item {cid} is at output index {} but was sent for {index}",
                item.index
            ));
        }
        checked.push((index, bytes));
    }
    Ok(checked)
}

fn corrupt(key: &ViewStagingKey) -> Error {
    Error::CorruptStaging(key.to_string())
}
