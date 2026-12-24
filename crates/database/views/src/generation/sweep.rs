//! The sweep: removes the rows of every view generation that is neither
//! served nor building, a replaced, failed or abandoned build's, with the
//! local keys that generation holds (its position keys `d/vi/`, group heads
//! `h/vh/`, entry count `h/vn/` and view-level tree root `h/vp/`, whose
//! nodes the prolly-node reclaim then drops), a bounded page per transaction
//! (`defra.view.gc.replaced_output`).
//!
//! A page reads each view's `h/vg/` with a validated get, so a switch that
//! commits first aborts it and the re-run decides again. A generation the
//! record no longer names is never named again (IDs come from `Db::allocate`),
//! and nothing writes into it: a build page validates that its generation
//! still builds. So the sweep needs nothing durable to resume from: a scan
//! from the start after a restart finds what is left.

use datastore::NamespaceView;
use storage::corekv::IterOptions;
use storage::keys::datastore::ViewCacheKey;
use storage::keys::utils::decode_uvarint_ascending;
use storage::keys::view::{ViewEntryCountKey, ViewGroupHeadKey, ViewPositionKey, ViewTreeRootKey};

use super::record::{read_record, GenerationRecord};
use crate::error::Result;

/// What one page of the sweep did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SweptPage {
    /// Rows removed.
    pub removed: usize,
    /// Where the page stopped, opaque: the next page starts after it.
    pub last: Option<Vec<u8>>,
    /// Whether the page reached the end of every view's rows.
    pub exhausted: bool,
}

/// Where a row sits: its view, and its generation when the key has one.
/// A row stored before views had generations has none, and is never served.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowPlace {
    pub view: u32,
    pub generation: Option<u64>,
}

/// The place of a row's `key`, or `None` for a key that names no view.
pub fn row_place(key: &[u8]) -> Option<RowPlace> {
    let rest = key.strip_prefix(ViewCacheKey::view_cache_prefix().as_slice())?;
    let (_, view) = decode_uvarint_ascending(rest).ok()?;
    let view = u32::try_from(view).ok()?;
    let rest = key.strip_prefix(ViewCacheKey::collection_prefix(view).as_slice())?;
    let generation = decode_uvarint_ascending(rest)
        .ok()
        .map(|(_, generation)| generation)
        .filter(|generation| key.starts_with(&ViewCacheKey::generation_prefix(view, *generation)));
    Some(RowPlace { view, generation })
}

/// Removes at most `size` keys of generations no view serves or builds,
/// starting after the cursor `after` a page before returned, in the caller's
/// transaction. Visiting a served or building generation costs one step and
/// a seek past it, so a page is bounded by `size` steps whatever it finds.
pub async fn sweep_page(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    after: Option<&[u8]>,
    size: usize,
) -> Result<SweptPage> {
    let budget = size.max(1);
    let (mut family, mut from) = after.and_then(read_cursor).unwrap_or((Family::Rows, None));
    let mut records = Vec::new();
    let mut page = SweptPage::default();
    let mut steps = 0;
    loop {
        let store = match family.in_headstore() {
            true => headstore,
            false => datastore,
        };
        let scan = Scan {
            store,
            headstore,
            family,
            budget: budget - steps,
        };
        let swept = scan.run(from.as_deref(), &mut records).await?;
        steps += swept.steps;
        page.removed += swept.removed;
        if let Some(last) = swept.last {
            page.last = Some(cursor(family, &last));
        }
        if !swept.exhausted {
            return Ok(page);
        }
        let Some(next) = family.next() else {
            page.exhausted = true;
            return Ok(page);
        };
        (family, from) = (next, None);
        page.last = Some(cursor(family, &[]));
        if steps == budget {
            return Ok(page);
        }
    }
}

/// A family of keys a generation holds, in the order the sweep visits them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    /// The view's rows, `/collection/vi/`.
    Rows,
    /// Position keys, `d/vi/`.
    Positions,
    /// Group heads, `h/vh/`.
    GroupHeads,
    /// Entry counts, `h/vn/`, one key per generation.
    EntryCounts,
    /// View-level tree roots, `h/vp/`, one key per generation.
    TreeRoots,
}

impl Family {
    const ALL: [Family; 5] = [
        Family::Rows,
        Family::Positions,
        Family::GroupHeads,
        Family::EntryCounts,
        Family::TreeRoots,
    ];

    fn tag(self) -> u8 {
        Self::ALL
            .iter()
            .position(|family| *family == self)
            .and_then(|tag| u8::try_from(tag).ok())
            .expect("five families")
    }

    fn of_tag(tag: u8) -> Option<Self> {
        Self::ALL.get(usize::from(tag)).copied()
    }

    fn next(self) -> Option<Self> {
        Self::of_tag(self.tag() + 1)
    }

    fn in_headstore(self) -> bool {
        matches!(
            self,
            Family::GroupHeads | Family::EntryCounts | Family::TreeRoots
        )
    }

    fn prefix(self) -> Vec<u8> {
        match self {
            Family::Rows => ViewCacheKey::view_cache_prefix(),
            Family::Positions => ViewPositionKey::START.to_vec(),
            Family::GroupHeads => ViewGroupHeadKey::START.to_vec(),
            Family::EntryCounts => ViewEntryCountKey::START.to_vec(),
            Family::TreeRoots => ViewTreeRootKey::START.to_vec(),
        }
    }

    /// Where `key` of this family sits, or `None` for a key that names no
    /// view.
    fn place(self, key: &[u8]) -> Option<RowPlace> {
        let (view, generation) = match self {
            Family::Rows => return row_place(key),
            Family::Positions => {
                ViewPositionKey::parse(key).map(|key| (key.view_collection, key.generation))?
            }
            Family::GroupHeads => {
                ViewGroupHeadKey::parse(key).map(|key| (key.view_collection, key.generation))?
            }
            Family::EntryCounts => {
                ViewEntryCountKey::parse(key).map(|key| (key.view_collection, key.generation))?
            }
            Family::TreeRoots => {
                ViewTreeRootKey::parse(key).map(|key| (key.view_collection, key.generation))?
            }
        };
        Some(RowPlace {
            view,
            generation: Some(generation),
        })
    }

    /// The first key after every key of `generation` of `view`: its prefix
    /// with the closing separator raised by one. `None` where a generation
    /// holds one key, which the next step passes anyway.
    fn past(self, view: u32, generation: u64) -> Option<Vec<u8>> {
        let mut past = match self {
            Family::Rows => ViewCacheKey::generation_prefix(view, generation),
            Family::Positions => ViewPositionKey::generation_prefix(view, generation),
            Family::GroupHeads => ViewGroupHeadKey::generation_prefix(view, generation),
            Family::EntryCounts | Family::TreeRoots => return None,
        };
        if let Some(separator) = past.last_mut() {
            *separator += 1;
        }
        Some(past)
    }
}

/// A page's cursor: the family it stopped in, then the last key it visited
/// there, if any.
fn cursor(family: Family, last: &[u8]) -> Vec<u8> {
    let mut cursor = vec![family.tag()];
    cursor.extend_from_slice(last);
    cursor
}

fn read_cursor(cursor: &[u8]) -> Option<(Family, Option<Vec<u8>>)> {
    let (tag, last) = cursor.split_first()?;
    let family = Family::of_tag(*tag)?;
    Some((family, (!last.is_empty()).then(|| last.to_vec())))
}

/// One family's part of a page.
struct Scan<'page> {
    store: &'page NamespaceView,
    headstore: &'page NamespaceView,
    family: Family,
    budget: usize,
}

/// What a page did in one family.
#[derive(Default)]
struct Swept {
    steps: usize,
    removed: usize,
    last: Option<Vec<u8>>,
    exhausted: bool,
}

impl Scan<'_> {
    async fn run(
        &self,
        after: Option<&[u8]>,
        records: &mut Vec<(u32, GenerationRecord)>,
    ) -> Result<Swept> {
        let mut options = IterOptions::new()
            .with_prefix(self.family.prefix())
            .with_keys_only(true);
        if let Some(after) = after {
            let mut start = after.to_vec();
            start.push(0);
            options = options.with_start(start);
        }
        let mut iter = self.store.iterator(options).await?;
        let mut doomed = Vec::new();
        let mut swept = Swept::default();
        while swept.steps < self.budget {
            let Some(pair) = iter.next().await? else {
                swept.exhausted = true;
                break;
            };
            swept.steps += 1;
            let key = pair.key.to_vec();
            let Some(place) = self.family.place(&key) else {
                swept.last = Some(key);
                continue;
            };
            let record = match records.iter().position(|(view, _)| *view == place.view) {
                Some(at) => &records[at].1,
                None => {
                    let record = read_record(self.headstore, place.view).await?;
                    records.push((place.view, record));
                    &records.last().expect("just pushed").1
                }
            };
            match place
                .generation
                .filter(|generation| names(record, *generation))
            {
                Some(generation) => {
                    if let Some(past) = self.family.past(place.view, generation) {
                        iter.seek(&past).await?;
                    }
                }
                None => doomed.push(key.clone()),
            }
            swept.last = Some(key);
        }
        iter.close().await?;
        swept.removed = doomed.len();
        for key in doomed {
            self.store.delete(&key).await?;
        }
        Ok(swept)
    }
}

/// Whether `record` names `generation` as served or building.
fn names(record: &GenerationRecord, generation: u64) -> bool {
    [&record.serving, &record.building]
        .into_iter()
        .flatten()
        .any(|named| named.id == generation)
}
