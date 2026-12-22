//! The sweep: removes the rows of every view generation that is neither
//! served nor building, a replaced, failed or abandoned build's, a bounded
//! page per transaction (`defra.view.gc.replaced_output`).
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

use super::record::{read_record, GenerationRecord};
use crate::error::Result;

/// What one page of the sweep did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SweptPage {
    /// Rows removed.
    pub removed: usize,
    /// The last key the page visited; the next page starts after it.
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

/// Removes at most `size` rows of generations no view serves or builds,
/// starting after `after`, in the caller's transaction. Visiting a served or
/// building generation costs one step and a seek past it, so a page is
/// bounded by `size` steps whatever it finds.
pub async fn sweep_page(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    after: Option<&[u8]>,
    size: usize,
) -> Result<SweptPage> {
    let mut options = IterOptions::new()
        .with_prefix(ViewCacheKey::view_cache_prefix())
        .with_keys_only(true);
    if let Some(after) = after {
        let mut start = after.to_vec();
        start.push(0);
        options = options.with_start(start);
    }
    let mut iter = datastore.iterator(options).await?;
    let mut records: Vec<(u32, GenerationRecord)> = Vec::new();
    let mut doomed = Vec::new();
    let mut page = SweptPage::default();
    let mut steps = 0;
    loop {
        if steps == size.max(1) {
            break;
        }
        let Some(pair) = iter.next().await? else {
            page.exhausted = true;
            break;
        };
        steps += 1;
        let key = pair.key.to_vec();
        let Some(place) = row_place(&key) else {
            page.last = Some(key);
            continue;
        };
        let record = match records.iter().find(|(view, _)| *view == place.view) {
            Some((_, record)) => record,
            None => {
                let record = read_record(headstore, place.view).await?;
                records.push((place.view, record));
                &records.last().expect("just pushed").1
            }
        };
        match place
            .generation
            .filter(|generation| names(record, *generation))
        {
            Some(generation) => {
                page.last = Some(key);
                iter.seek(&past_generation(place.view, generation)).await?;
            }
            None => {
                doomed.push(key.clone());
                page.last = Some(key);
            }
        }
    }
    iter.close().await?;
    page.removed = doomed.len();
    for key in doomed {
        datastore.delete(&key).await?;
    }
    Ok(page)
}

/// Whether `record` names `generation` as served or building.
fn names(record: &GenerationRecord, generation: u64) -> bool {
    [&record.serving, &record.building]
        .into_iter()
        .flatten()
        .any(|named| named.id == generation)
}

/// The first key after every row of `generation` of `view`: its prefix
/// with the closing separator raised by one.
fn past_generation(view: u32, generation: u64) -> Vec<u8> {
    let mut past = ViewCacheKey::generation_prefix(view, generation);
    if let Some(separator) = past.last_mut() {
        *separator += 1;
    }
    past
}
