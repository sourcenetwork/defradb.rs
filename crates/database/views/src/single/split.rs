//! The view listing's `SplitGroups` (`defra.view.status.listing.fields`):
//! how many groups of one generation hold heads that compete.

use cid::Cid;
use datastore::NamespaceView;
use storage::corekv::IterOptions;
use storage::keys::view::ViewGroupHeadKey;
use storage::merge::head_set::Set;
use storage::namespace::Namespace;

use super::winner::{competing, Head};
use crate::error::{Error, Result};
use crate::sync::Headers;

/// How many keys or headers a count reads before it lets other tasks run.
const SCAN_SLICE: u32 = 1024;

/// How many groups of `generation` of the view `view` are split: two of
/// their heads compete, with different members. Read from a scan and header
/// reads that decide nothing; a group with one head reads no header.
pub async fn split_groups(headstore: &NamespaceView, view: u32, generation: u64) -> Result<u64> {
    let opts = IterOptions::new()
        .with_prefix(ViewGroupHeadKey::generation_prefix(view, generation))
        .with_validation(false);
    let mut iter = headstore.iterator(opts).await?;
    let mut budget = workers::Budget::new(SCAN_SLICE);
    let mut several = Vec::new();
    while let Some(pair) = iter.next().await? {
        budget.spend(1).await;
        let corrupt = || Error::CorruptGroupHead(String::from_utf8_lossy(&pair.key).into_owned());
        let set = Set::read(&pair.value).ok_or_else(corrupt)?;
        if set.live().nth(1).is_none() {
            continue;
        }
        let heads = set
            .live()
            .map(|(name, _)| Cid::try_from(name).map_err(|_| corrupt()))
            .collect::<Result<Vec<_>>>()?;
        several.push(heads);
    }
    iter.close().await?;
    let blockstore = headstore.sibling(Namespace::Blockstore);
    let mut headers = Headers::new(&blockstore, std::iter::empty());
    let mut split = 0;
    for cids in several {
        let mut heads = Vec::with_capacity(cids.len());
        for cid in cids {
            budget.spend(1).await;
            let header = headers.header(&cid).await?;
            heads.push(Head {
                cid,
                priority: header.as_ref().map_or(0, |header| header.priority),
                root: header.and_then(|header| header.root),
            });
        }
        if competing(&heads) {
            split += 1;
        }
    }
    Ok(split)
}
