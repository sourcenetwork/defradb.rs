//! Staged versions (`defra.view.sync.admission.complete`,
//! `.staged_reclaim`, `ViewPush`'s staging, `ViewStagedDrop`): a version a
//! node cannot admit yet is kept under a marker `d/vt/[view]/[header CID]`,
//! which names the peer bringing it in and holds its header. Each item
//! fetched for it goes into the blockstore, and its CID under the marker as
//! `d/vt/[view]/[header CID]/[index]`. Queries read items only through a
//! group's positions, which only an admission writes, so a staged version is
//! never served; its header reaches the blockstore when it is admitted.
//!
//! A version that is dropped, or was admitted, loses its item keys a page per
//! transaction, the last ones first, under a marker that says it is being
//! dropped; a restart goes on where it stopped, and a push of the version
//! stops it. A page deletes the items' blocks too, unless an output serves
//! the version.

use std::collections::BTreeMap;

use cid::Cid;
use datastore::NamespaceView;
use defra_core::block::generate_cid_from_bytes;
use defra_core::view_block::{GroupHeader, ViewItem};
use storage::corekv::{IterOptions, Key};
use storage::keys::view::ViewStagingKey;
use storage::namespace::Namespace;

use super::admit::is_head_anywhere;
use crate::error::{Error, Result};

/// The most item keys an admission deletes itself. Those of a larger version
/// are left to [`drop_page`], so an admission's size does not double with
/// them.
const UNSTAGE_AT_ONCE: u64 = 256;

/// How many keys [`staged_count`] reads before it lets other tasks run.
const SCAN_SLICE: u32 = 1024;

/// What brings a staged version in: the view's collection ID, which peers
/// name it by, the peer that brings the version in, and the version's header
/// bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedMarker {
    /// The view's collection ID.
    pub collection: String,
    /// The peer the version's items are fetched from first: its sender, the
    /// latest one when several pushed it directly. Only one is kept so that a
    /// marker does not grow with the peers that push the version. What that
    /// gives up is small: if the latest stops serving the version while an
    /// earlier one is away, it is dropped though the earlier one may have it.
    /// The latest then usually serves a newer version of the group, which is
    /// taken instead, and a pull brings what is still missing.
    pub peer: String,
    /// Whether `peer` pushed it directly, and so was told it is taken and
    /// will not send it again; a broadcast was never answered
    /// (`ViewStagedOwner`). `false` in the marker of a version being dropped.
    pub direct: bool,
    /// The version's header bytes.
    pub header: Vec<u8>,
}

/// Whether a staged version is being brought in or dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Its items are being fetched, or it waits to be admitted.
    Staged,
    /// Its item keys are being deleted, a page per transaction.
    Dropping,
}

/// A marker's value (`ViewStagingMarker`).
struct Marker {
    state: State,
    /// A number of its own for every staging, so whoever decided on the
    /// version sees that it was pushed again since.
    tag: u64,
    by: StagedMarker,
}

impl Marker {
    /// The state as one byte (a direct push, a broadcast, or being dropped),
    /// the tag as eight big-endian bytes, the
    /// collection ID and the peer, each after its length as two big-endian
    /// bytes, then the header.
    fn encode(&self) -> Vec<u8> {
        let by = &self.by;
        let mut bytes =
            Vec::with_capacity(13 + by.collection.len() + by.peer.len() + by.header.len());
        bytes.push(match self.state {
            State::Staged if by.direct => 0,
            State::Staged => 1,
            State::Dropping => 2,
        });
        bytes.extend_from_slice(&self.tag.to_be_bytes());
        for text in [&by.collection, &by.peer] {
            let text = text.as_bytes();
            let len = u16::try_from(text.len()).unwrap_or(u16::MAX);
            bytes.extend_from_slice(&len.to_be_bytes());
            bytes.extend_from_slice(&text[..usize::from(len)]);
        }
        bytes.extend_from_slice(&by.header);
        bytes
    }

    /// Reads back what [`Marker::encode`] wrote.
    fn decode(bytes: &[u8]) -> Option<Self> {
        let (state, rest) = bytes.split_first()?;
        let (state, direct) = match state {
            0 => (State::Staged, true),
            1 => (State::Staged, false),
            2 => (State::Dropping, false),
            _ => return None,
        };
        let (tag, rest) = rest.split_first_chunk::<8>()?;
        let (collection, rest) = read_text(rest)?;
        let (peer, rest) = read_text(rest)?;
        Some(Self {
            state,
            tag: u64::from_be_bytes(*tag),
            by: StagedMarker {
                collection,
                peer,
                direct,
                header: rest.to_vec(),
            },
        })
    }

    /// The marker of `key` with a validated get: a transaction that decides
    /// on it aborts when it changes first.
    async fn read(datastore: &NamespaceView, key: &ViewStagingKey) -> Result<Option<Self>> {
        datastore
            .get(&key.bytes())
            .await?
            .map(|bytes| Self::decode(&bytes).ok_or_else(|| corrupt(key)))
            .transpose()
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
    /// The items fetched so far, by output index: their CIDs, whose blocks
    /// are stored. Not read while the version is being dropped.
    pub items: BTreeMap<u32, Cid>,
    /// The tag of the staging this was read under.
    tag: u64,
    dropping: bool,
}

/// A checked item of a staged version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedItem {
    /// Its output index.
    pub index: u32,
    /// Its CID.
    pub cid: Cid,
    /// Its bytes.
    pub bytes: Vec<u8>,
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

    /// Whether it is being dropped, or was admitted: only [`drop_page`] is
    /// left to do.
    pub fn is_dropping(&self) -> bool {
        self.dropping
    }
}

/// Stages the version `header_cid` of the view `view`, which `marker` says
/// who brings in, under `tag`, a number no earlier staging of it had. Staging
/// it again keeps the items fetched so far and stops a drop
/// (`ViewStagedDrop`'s `Push`). A broadcast of a version pushed directly
/// leaves it owed to the peer that pushed it (`ViewStagedOwner`'s
/// `Broadcast`), so the marker is read with a validated get. A direct push
/// takes the place of any earlier sender: see [`StagedMarker::peer`].
pub async fn stage_version(
    datastore: &NamespaceView,
    view: u32,
    header_cid: Cid,
    marker: &StagedMarker,
    tag: u64,
) -> Result<()> {
    let key = ViewStagingKey::marker(view, header_cid);
    let owed = match Marker::read(datastore, &key).await? {
        Some(held) if held.by.direct && !marker.direct => Some(held.by),
        _ => None,
    };
    let value = Marker {
        state: State::Staged,
        tag,
        by: owed.unwrap_or_else(|| marker.clone()),
    };
    datastore.set(&key.bytes(), &value.encode()).await?;
    Ok(())
}

/// Stores the blocks of `items`, and records them under the marker of the
/// staged version `header_cid` of the view `view`, which must still be
/// staged: the marker is read with a validated get, so a drop that commits
/// first aborts the record, and its re-run records nothing (`ViewPush`'s
/// `INV_ItemsAccounted`). Returns whether it recorded them.
pub async fn record_staged_items(
    datastore: &NamespaceView,
    view: u32,
    header_cid: Cid,
    items: &[StagedItem],
) -> Result<bool> {
    let key = ViewStagingKey::marker(view, header_cid);
    match Marker::read(datastore, &key).await? {
        Some(marker) if marker.state == State::Staged => {}
        _ => return Ok(false),
    }
    let blockstore = datastore.sibling(Namespace::Blockstore);
    for item in items {
        let cid = item.cid.to_bytes();
        blockstore.set(&cid, &item.bytes).await?;
        datastore
            .set(
                &ViewStagingKey::item(view, header_cid, item.index).bytes(),
                &cid,
            )
            .await?;
    }
    Ok(true)
}

/// The peer that brings in the version `header_cid` of the view `view`, as its
/// marker names it, from a read that decides nothing; `None` when it is not
/// staged. None of its items are read.
pub async fn staged_sender(
    datastore: &NamespaceView,
    view: u32,
    header_cid: Cid,
) -> Result<Option<String>> {
    let key = ViewStagingKey::marker(view, header_cid);
    let Some(bytes) = datastore.get_parts(&key.bytes(), &[]).await? else {
        return Ok(None);
    };
    let marker = Marker::decode(&bytes).ok_or_else(|| corrupt(&key))?;
    Ok(Some(marker.by.peer))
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
    let marker = Marker::decode(&bytes).ok_or_else(|| corrupt(&key))?;
    let mut staged = Staged {
        view,
        header_cid,
        header: GroupHeader::decode(&marker.by.header)?,
        marker: marker.by,
        items: BTreeMap::new(),
        tag: marker.tag,
        dropping: marker.state == State::Dropping,
    };
    if staged.dropping {
        return Ok(Some(staged));
    }
    let opts = IterOptions::new()
        .with_prefix(ViewStagingKey::items_prefix(view, &header_cid))
        .with_validation(false);
    let mut iter = datastore.iterator(opts).await?;
    while let Some(pair) = iter.next().await? {
        let (index, cid) = read_item(&pair.key, &pair.value)?;
        staged.items.insert(index, cid);
    }
    iter.close().await?;
    Ok(Some(staged))
}

/// The output index and CID an item key and its value hold.
fn read_item(key: &[u8], value: &[u8]) -> Result<(u32, Cid)> {
    let broken = || Error::CorruptStaging(String::from_utf8_lossy(key).into());
    let index = ViewStagingKey::parse(key)
        .and_then(|key| key.output_index)
        .ok_or_else(broken)?;
    let cid = Cid::try_from(value).map_err(|_| broken())?;
    Ok((index, cid))
}

/// Every version staged for the view `view`, or for every view, with its
/// marker, those being dropped included, from reads that decide nothing: what
/// a restart resumes.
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
        let marker = Marker::decode(&pair.value).ok_or_else(|| corrupt(&key))?;
        markers.push((key.view_collection, key.header, marker.by));
    }
    iter.close().await?;
    Ok(markers)
}

/// How many versions of the view `view` wait to be admitted, those being
/// dropped left out (`defra.view.status.listing.fields`), from reads that
/// decide nothing. It passes over the key of every item fetched for them.
pub async fn staged_count(datastore: &NamespaceView, view: u32) -> Result<u64> {
    let opts = IterOptions::new()
        .with_prefix(ViewStagingKey::view_prefix(view))
        .with_validation(false);
    let mut iter = datastore.iterator(opts).await?;
    let mut budget = workers::Budget::new(SCAN_SLICE);
    let mut count = 0;
    while let Some(pair) = iter.next().await? {
        budget.spend(1).await;
        let Some(key) = ViewStagingKey::parse(&pair.key) else {
            continue;
        };
        if !key.is_marker() {
            continue;
        }
        let marker = Marker::decode(&pair.value).ok_or_else(|| corrupt(&key))?;
        count += u64::from(marker.state == State::Staged);
    }
    iter.close().await?;
    Ok(count)
}

/// Whether `staged` is still staged as it was read: neither dropped,
/// admitted nor staged again since.
pub(super) async fn still_staged(datastore: &NamespaceView, staged: &Staged) -> Result<bool> {
    let key = ViewStagingKey::marker(staged.view, staged.header_cid);
    Ok(Marker::read(datastore, &key)
        .await?
        .is_some_and(|marker| marker.state == State::Staged && marker.tag == staged.tag))
}

/// Starts dropping `staged` by marking it so, unless it changed since it was
/// read: a version pushed again meanwhile was answered as taken
/// (`ViewStagedDrop`'s `BeginDrop`). With `keep_header`, its header goes to
/// the blockstore, as a version that became an ancestor of an admitted one
/// keeps it. Returns whether it is being dropped; [`drop_page`] does the rest.
pub async fn begin_drop(
    datastore: &NamespaceView,
    staged: &Staged,
    keep_header: bool,
) -> Result<bool> {
    if !still_staged(datastore, staged).await? {
        return Ok(false);
    }
    if keep_header {
        datastore
            .sibling(Namespace::Blockstore)
            .set(&staged.header_cid.to_bytes(), &staged.marker.header)
            .await?;
    }
    let value = Marker {
        state: State::Dropping,
        tag: staged.tag,
        by: staged.marker.clone(),
    };
    datastore
        .set(
            &ViewStagingKey::marker(staged.view, staged.header_cid).bytes(),
            &value.encode(),
        )
        .await?;
    Ok(true)
}

/// Deletes the last `size` item keys of the version `header_cid` of the view
/// `view`, which is being dropped, and its marker once none is left
/// (`ViewStagedDrop`'s `PageRead` and `PageCommit`). The items' blocks go
/// too, unless an output of this node serves the version or `keep_blocks`
/// says that another view may hold them. The marker is read with a validated
/// get, so a push that commits first aborts the page; a block put since the
/// page began conflicts with its delete. Returns whether nothing is left to
/// do, because the drop ended or was stopped.
pub async fn drop_page(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    header_cid: Cid,
    keep_blocks: bool,
    size: usize,
) -> Result<bool> {
    let key = ViewStagingKey::marker(view, header_cid);
    let marker = match Marker::read(datastore, &key).await? {
        Some(marker) if marker.state == State::Dropping => marker,
        _ => return Ok(true),
    };
    let header = GroupHeader::decode(&marker.by.header)?;
    let keep_blocks =
        keep_blocks || is_head_anywhere(headstore, datastore, view, header_cid, &header).await?;
    let opts = IterOptions::new()
        .with_prefix(ViewStagingKey::items_prefix(view, &header_cid))
        .with_reverse(true)
        .with_validation(false);
    let mut iter = datastore.iterator(opts).await?;
    let mut items = Vec::with_capacity(size);
    let mut last = true;
    while let Some(pair) = iter.next().await? {
        if items.len() == size {
            last = false;
            break;
        }
        let (_, cid) = read_item(&pair.key, &pair.value)?;
        items.push((pair.key.to_vec(), cid));
    }
    iter.close().await?;
    let blockstore = datastore.sibling(Namespace::Blockstore);
    for (item, cid) in items {
        datastore.delete(&item).await?;
        if !keep_blocks {
            blockstore.delete(&cid.to_bytes()).await?;
        }
    }
    if last {
        datastore.delete(&key.bytes()).await?;
    }
    Ok(last)
}

/// Takes the version `header_cid` of the view `view`, admitted or held
/// already, out of `Staged`, if it was there (`ViewStagedDrop`'s
/// `AfterAdmission`): the `count` item keys it can have go with its marker
/// when they are few, and otherwise it is marked for [`drop_page`]. A marker
/// staged after this transaction began is dropped by its own fetch once it
/// finds the version held.
pub(super) async fn unstage(
    datastore: &NamespaceView,
    view: u32,
    header_cid: Cid,
    count: u64,
) -> Result<()> {
    let key = ViewStagingKey::marker(view, header_cid);
    if datastore.get_parts(&key.bytes(), &[]).await?.is_none() {
        return Ok(());
    }
    let Some(marker) = Marker::read(datastore, &key).await? else {
        return Ok(());
    };
    if count > UNSTAGE_AT_ONCE {
        let value = Marker {
            state: State::Dropping,
            ..marker
        };
        datastore.set(&key.bytes(), &value.encode()).await?;
        return Ok(());
    }
    datastore.delete(&key.bytes()).await?;
    for index in (0..count).filter_map(|index| u32::try_from(index).ok()) {
        datastore
            .delete(&ViewStagingKey::item(view, header_cid, index).bytes())
            .await?;
    }
    Ok(())
}

/// Checks a page of items fetched for the staged version `header_cid`,
/// whose header is `header`, starting at output index `from`: each item's
/// CID is that of its bytes, and it is canonical and of this version at its
/// own index (`defra.view.sync.admission.invalid`). Returns the items, or [`Error::InvalidStagedItem`] for the first invalid
/// one.
pub fn check_staged_page(
    header_cid: &Cid,
    header: &GroupHeader,
    from: u32,
    items: Vec<(Cid, Vec<u8>)>,
) -> Result<Vec<StagedItem>> {
    checked_page(header_cid, header, from, items).map_err(Error::InvalidStagedItem)
}

fn checked_page(
    header_cid: &Cid,
    header: &GroupHeader,
    from: u32,
    items: Vec<(Cid, Vec<u8>)>,
) -> std::result::Result<Vec<StagedItem>, String> {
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
        checked.push(StagedItem { index, cid, bytes });
    }
    Ok(checked)
}

fn corrupt(key: &ViewStagingKey) -> Error {
    Error::CorruptStaging(key.to_string())
}
