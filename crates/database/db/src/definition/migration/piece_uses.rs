//! Records of what uses each Blob value, for values stored before there were any.
//! A sweep would take those for unused.
//! Model: `proofs/tla/PieceUseUpgrade.tla`.

use std::collections::VecDeque;

use cid::Cid;
use defra_core::{BlobValue, Block, CrdtDelta, ListRoot};
use rapidhash::RapidHashSet;
use storage::stores::piece_keys::list_key;

use crate::database::DB;
use crate::docid::map::{get_doc_ref, piece_owners, set_list_named, set_value_list};
use crate::error::{Error, Result};
use crate::txn::DbTxn;
use crate::write::piece_sweep::cid_of;

/// `v1` databases have no `/blob/value/` records, so they do the work again.
const PIECE_USES_MARKER: &[u8] = b"/migration/piece-uses/v2";

impl DB {
    /// Record what uses every stored Blob value, once.
    pub(crate) async fn record_piece_uses(&self) -> Result<()> {
        let txn = self.new_txn(true).await?;
        let done = txn.systemstore()?.has(PIECE_USES_MARKER).await;
        txn.discard()?;
        if done.map_err(Error::from)? {
            return Ok(());
        }
        let mut recorded = 0usize;
        let mut after = None;
        while let Some(page) = self.keys_after(list_key(&[]), &mut after).await? {
            for root in page.iter().filter_map(|key| cid_of(&key[1..])) {
                let Ok(root) = ListRoot::from_cid(&root) else {
                    continue;
                };
                self.record_uses_of(root).await?;
                recorded += 1;
            }
        }
        // Last: a run that stopped part way starts again.
        let txn = self.new_txn(false).await?;
        txn.systemstore()?
            .set(PIECE_USES_MARKER, &[])
            .await
            .map_err(Error::from)?;
        txn.commit().await?;
        if recorded > 0 {
            tracing::info!(
                values = recorded,
                "recorded what uses the stored Blob values"
            );
        }
        Ok(())
    }

    async fn record_uses_of(&self, root: ListRoot) -> Result<()> {
        match self.piece_store().get_list(root).await {
            Ok(Some(list)) => self.piece_store().record_list(&list).await?,
            Ok(None) => return Ok(()),
            // A damaged list reads as nothing with or without its pieces.
            Err(error) => tracing::warn!(%error, "a stored Blob list does not read"),
        }
        let txn = self.new_txn(true).await?;
        let owners = piece_owners(&txn.systemstore()?, &root).await;
        txn.discard()?;
        for doc_id in owners? {
            self.record_naming_blocks(root, &doc_id).await?;
        }
        Ok(())
    }

    /// Records each kept field block of `doc_id` that names `root`.
    async fn record_naming_blocks(&self, root: ListRoot, doc_id: &str) -> Result<()> {
        let txn = self.new_txn(false).await?;
        name_blocks(&txn, root, doc_id).await?;
        txn.commit().await?;
        Ok(())
    }
}

/// Lets go of its views of `txn` as it returns: a commit refuses while one is left.
async fn name_blocks(txn: &DbTxn, root: ListRoot, doc_id: &str) -> Result<()> {
    let systemstore = txn.systemstore()?;
    let Some(doc) = get_doc_ref(&systemstore, doc_id).await? else {
        return Ok(());
    };
    let blockstore = txn.blockstore()?;
    let heads =
        crate::block::builder::DocHeadsSnapshot::load(&txn.headstore()?, doc.doc_short_id).await?;
    let mut queue: VecDeque<Cid> = heads
        .fields()
        .flat_map(|(_, heads)| heads.iter().copied())
        .collect();
    let mut seen: RapidHashSet<Cid> = queue.iter().copied().collect();
    while let Some(cid) = queue.pop_front() {
        let Some(block) = crate::block::cleanup::load_block(&blockstore, &cid).await? else {
            continue;
        };
        if may_name(&block, root) {
            set_list_named(&systemstore, &root, &cid).await?;
            if let Some(value) = named_value(&block, root) {
                set_value_list(&systemstore, &value).await?;
            }
        }
        for parent in block.heads.into_iter().flatten() {
            if seen.insert(parent) {
                queue.push_back(parent);
            }
        }
    }
    Ok(())
}

/// Whether the block names `root`. An encrypted one counts as naming it: its key
/// may not be here, and a value kept too long is better than one lost.
fn may_name(block: &Block, root: ListRoot) -> bool {
    let holds_value = matches!(block.delta, CrdtDelta::Lww(_) | CrdtDelta::Immutable(_));
    holds_value && (block.encryption.is_some() || named_value(block, root).is_some())
}

/// The value of `root` that a block in the clear names.
fn named_value(block: &Block, root: ListRoot) -> Option<BlobValue> {
    let named = |data: &[u8]| {
        BlobValue::from_cbor(data)
            .ok()
            .filter(|value| value.pieces_root() == Some(root))
    };
    match &block.delta {
        _ if block.encryption.is_some() => None,
        CrdtDelta::Lww(delta) => named(&delta.data),
        CrdtDelta::Immutable(delta) => delta.fields.values().find_map(|data| named(data)),
        _ => None,
    }
}
