//! Whether a replay or a retry may push a document to its replicator: the
//! serve gate the node's P2P peer bound decides, once per document, with the
//! peer's identity proved once per replay (`defra.acp.exchange.share`). The
//! identity challenge is network work: it crosses to the edge.

use std::sync::Arc;

use p2p::transport::PeerId;
use storage::corekv::Store;

use crate::database::DB;

/// The share decisions of one replay or retry to one peer.
pub(crate) struct SendCheck<'a> {
    gate: Option<Arc<p2p::access::LateBoundServeAcp>>,
    network: Option<p2p::network::Network>,
    peer_id: &'a PeerId,
    identity: Option<acp::Identity>,
}

impl<'a> SendCheck<'a> {
    pub(crate) fn new<S>(db: &DB<S>, peer_id: &'a PeerId) -> Self
    where
        S: Store,
    {
        Self {
            gate: db.send_gate(),
            network: db.network().ok(),
            peer_id,
            identity: None,
        }
    }

    /// Whether document `doc_id` of `collection_id` may be pushed to the
    /// peer: always, unless the gate alone decides who is sent it.
    pub(crate) async fn allows(&mut self, collection_id: &str, doc_id: &str) -> bool {
        let Some(gate) = self.gate.clone() else {
            return true;
        };
        let Some(serve) = gate.get() else {
            return true;
        };
        let Some(meta) = serve.gate.document_meta(collection_id, doc_id).await else {
            return true;
        };
        if self.identity.is_none() {
            self.identity = Some(self.prove(Arc::clone(&gate)).await);
        }
        let identity = self.identity.as_ref().expect("identity set");
        serve.gate.may_read(identity, &meta).await
    }

    /// The identity the peer proves, asked from the edge.
    async fn prove(&self, gate: Arc<p2p::access::LateBoundServeAcp>) -> acp::Identity {
        let peer = self.peer_id.clone();
        let challenge = move || async move {
            match gate.get() {
                Some(serve) => serve.identity_of(&peer).await,
                None => acp::Identity::Anonymous,
            }
        };
        let proved = match &self.network {
            Some(network) => network.hand_off(challenge).await,
            None => Some(challenge().await),
        };
        proved.unwrap_or(acp::Identity::Anonymous)
    }
}
