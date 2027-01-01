use crate::{Node, Result};

impl Node {
    /// Catch up to a peer's certified watermarks in epoch order, up to
    /// `max_epochs`. Each epoch commits independently, so another call resumes
    /// at the last verified epoch after an interrupted exchange.
    pub async fn sync_collection_watermarks(
        &self,
        peer: &str,
        collection_id: &str,
        max_epochs: usize,
    ) -> Result<Vec<u64>> {
        if max_epochs > 128 {
            return Err(
                db::Error::Other("watermark catch-up exceeds the epoch limit".into()).into(),
            );
        }
        let mut installed = Vec::with_capacity(max_epochs);
        for _ in 0..max_epochs {
            let Some(epoch) = self.pull_collection_watermark(peer, collection_id).await? else {
                break;
            };
            installed.push(epoch);
        }
        Ok(installed)
    }

    /// Retrieve and install the next certified watermark for a public collection.
    /// Returns its epoch, or `None` when the peer has no newer watermark.
    pub async fn pull_collection_watermark(
        &self,
        peer: &str,
        collection_id: &str,
    ) -> Result<Option<u64>> {
        let verifier = self.state().checkpoint_verifier.clone().ok_or_else(|| {
            db::Error::Other("collection watermark verifier is not configured".into())
        })?;
        let transport = self
            .p2p_system()
            .ok_or(crate::Error::P2pDisabled)?
            .pinc_transport()
            .ok_or(crate::Error::StreamProtocolsNeedP2P)?;
        Ok(defra_p2p_adapter::pull_collection_watermark(
            self.database().clone(),
            verifier,
            transport,
            peer,
            collection_id,
        )
        .await?)
    }
}
