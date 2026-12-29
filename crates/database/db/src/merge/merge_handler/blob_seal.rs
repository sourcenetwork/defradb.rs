//! Keeps the keys of synced sealed `Blob` values, and finds the commit that names a value.

use super::*;
use defra_core::{BlobValue, ListRoot};
use storage::stores::piece_keys::seal_key;

/// Records that the field block `cid` names a cut value, and stores the key a
/// sealed one carries when its block gives one.
pub(super) async fn record_named(
    datastore: &mut NamespaceView,
    cid: &Cid,
    data: &[u8],
) -> std::result::Result<(), MergeError> {
    // A value that does not decode is left to the field merge, which reports it.
    let Ok(value) = BlobValue::from_cbor(data) else {
        return Ok(());
    };
    if let Some(root) = value.pieces_root() {
        let systemstore = datastore.sibling(storage::namespace::Namespace::Systemstore);
        crate::docid::map::set_list_named(&systemstore, &root, cid)
            .await
            .map_err(MergeError::Database)?;
        crate::docid::map::set_value_list(&systemstore, &value.id(), &root)
            .await
            .map_err(MergeError::Database)?;
    }
    let (Some(seal), Some(key)) = (value.seal(), value.sealed_key()) else {
        return Ok(());
    };
    let key_ref = seal_key(&seal.root.to_cid().to_bytes(), seal.key.as_bytes());
    datastore
        .root()
        .set(&key_ref, key.as_bytes())
        .await
        .map_err(|error| MergeError::Storage(error.to_string()))
}

impl DbMergeHandler {
    /// Whether the stored field block `cid` names the Blob list `root`.
    ///
    /// The record comes first: it answers for an encrypted block too, whose key
    /// an access policy refuses to a caller that names nobody.
    pub async fn block_names_list(
        &self,
        systemstore: &NamespaceView,
        cid: &Cid,
        block: &[u8],
        root: ListRoot,
    ) -> crate::Result<bool> {
        if crate::docid::map::is_list_named(systemstore, &root, cid).await? {
            return Ok(true);
        }
        let names = |data: &[u8]| {
            BlobValue::from_cbor(data).is_ok_and(|value| value.pieces_root() == Some(root))
        };
        let block = Block::from_dag_cbor(block).map_err(|error| {
            crate::Error::Other(format!("a field block does not decode: {error}"))
        })?;
        Ok(match &block.delta {
            CrdtDelta::Lww(delta) => match self
                .decrypt_block_data_locally(&delta.data, block.encryption.as_ref())
                .await
            {
                Ok(data) => names(&data),
                Err(error) => {
                    tracing::debug!(%error, "a field block did not open");
                    false
                }
            },
            CrdtDelta::Immutable(delta) => delta.fields.values().any(|data| names(data)),
            _ => false,
        })
    }

    /// The field of `doc_id` that holds the pieces of `root`, and the commit nearest to its heads that says so.
    /// Peers serve a value by both, and a view or a lens may have given the field another name.
    pub async fn blob_commit(
        &self,
        doc_id: &str,
        root: ListRoot,
    ) -> crate::Result<Option<(String, Cid)>> {
        let txn = self.db.new_txn(true).await?;
        let found = self.find_blob_commit(&txn, doc_id, root).await;
        let _ = txn.discard();
        found
    }

    async fn find_blob_commit(
        &self,
        txn: &crate::txn::DbTxn,
        doc_id: &str,
        root: ListRoot,
    ) -> crate::Result<Option<(String, Cid)>> {
        let systemstore = txn.systemstore()?;
        let Some(doc) = crate::docid::map::get_doc_ref(&systemstore, doc_id).await? else {
            return Ok(None);
        };
        let Some(collection) = self.db.find_collection_by_root_id(doc.collection_short_id) else {
            return Ok(None);
        };
        let headstore = txn.headstore()?;
        let heads =
            crate::block::builder::DocHeadsSnapshot::load(&headstore, doc.doc_short_id).await?;
        let blockstore = txn.blockstore()?;
        // A block keeps the name its field had: one the schema lost may be a renamed Blob.
        let maybe_blob = |name: &str| {
            collection
                .schema()
                .field_by_name(name)
                .is_none_or(|field| field.kind.is_blob())
        };
        let mut queue: std::collections::VecDeque<(&str, Cid)> = heads
            .fields()
            .filter(|(field, _)| maybe_blob(field))
            .flat_map(|(field, heads)| heads.iter().map(move |head| (field, *head)))
            .collect();
        let mut seen: rapidhash::RapidHashSet<(&str, Cid)> = queue.iter().copied().collect();
        let mut read = 0usize;
        while let Some((field, cid)) = queue.pop_front() {
            read += 1;
            if read.is_multiple_of(64) {
                workers::yield_now().await;
            }
            let Some(bytes) = blockstore.get(&cid.to_bytes()).await? else {
                continue;
            };
            if self
                .block_names_list(&systemstore, &cid, &bytes, root)
                .await?
            {
                return Ok(Some((field.to_owned(), cid)));
            }
            let block = Block::from_dag_cbor(&bytes).map_err(|error| {
                crate::Error::Other(format!("a field block does not decode: {error}"))
            })?;
            for parent in block.heads.into_iter().flatten() {
                if seen.insert((field, parent)) {
                    queue.push_back((field, parent));
                }
            }
        }
        Ok(None)
    }
}
