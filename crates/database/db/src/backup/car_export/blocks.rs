//! Where an export reads blocks: the snapshot's block store, with an
//! encryption block looked up in the encryption store first, as the KMS
//! stores it (`access/kms.rs`).

use bytes::Bytes;
use cid::Cid;
use datastore::NamespaceView;

/// The block stores of the export's snapshot.
pub(super) struct Blocks {
    blockstore: NamespaceView,
    encstore: NamespaceView,
}

impl Blocks {
    pub fn new(blockstore: NamespaceView, encstore: NamespaceView) -> Self {
        Self {
            blockstore,
            encstore,
        }
    }

    /// The bytes of the block `cid`, `None` when the node does not hold it.
    pub async fn block(&self, cid: &Cid) -> crate::Result<Option<Bytes>> {
        Ok(self.blockstore.get_parts(&cid.to_bytes(), &[]).await?)
    }

    /// The bytes of the encryption block `cid`.
    pub async fn encryption(&self, cid: &Cid) -> crate::Result<Option<Bytes>> {
        let key = cid.to_bytes();
        if let Some(bytes) = self.encstore.get_parts(&key, &[]).await? {
            return Ok(Some(bytes));
        }
        Ok(self.blockstore.get_parts(&key, &[]).await?)
    }

    /// The bytes of a block of any kind: a block store block, or else an
    /// encryption block.
    pub async fn any(&self, cid: &Cid) -> crate::Result<Option<Bytes>> {
        let key = cid.to_bytes();
        if let Some(bytes) = self.blockstore.get_parts(&key, &[]).await? {
            return Ok(Some(bytes));
        }
        Ok(self.encstore.get_parts(&key, &[]).await?)
    }
}
