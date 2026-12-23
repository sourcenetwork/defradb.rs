//! Whether a replay or a retry may push a document to its replicator: the
//! serve gate the node's P2P peer bound decides, once per document, with the
//! peer's identity proved once per replay (`defra.acp.exchange.share`). The
//! identity challenge is network work: it crosses to the edge.

use std::sync::Arc;

use p2p::access::SendDecision;
use p2p::peer_identity::Unproved;
use p2p::transport::PeerId;
use storage::corekv::Store;

use crate::database::DB;

/// The share decisions of one replay or retry to one peer.
pub(crate) struct SendCheck<'a> {
    gate: Option<Arc<p2p::access::LateBoundServeAcp>>,
    network: Option<p2p::network::Network>,
    peer_id: &'a PeerId,
    identity: Option<Result<acp::Identity, Unproved>>,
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
    pub(crate) async fn allows(&mut self, collection_id: &str, doc_id: &str) -> SendDecision {
        let Some(gate) = self.gate.clone() else {
            return SendDecision::Send;
        };
        let Some(serve) = gate.get() else {
            return SendDecision::Send;
        };
        let Some(meta) = serve.gate.document_meta(collection_id, doc_id).await else {
            return SendDecision::Send;
        };
        if self.identity.is_none() {
            self.identity = Some(self.prove(Arc::clone(&gate)).await);
        }
        match self.identity.as_ref().expect("identity set") {
            Ok(identity) => SendDecision::of(serve.gate.may_read(identity, &meta).await),
            Err(Unproved) => SendDecision::Undecided,
        }
    }

    /// The identity the peer proves, asked from the edge.
    async fn prove(
        &self,
        gate: Arc<p2p::access::LateBoundServeAcp>,
    ) -> Result<acp::Identity, Unproved> {
        let peer = self.peer_id.clone();
        let challenge = move || async move {
            match gate.get() {
                Some(serve) => serve.proved_identity(&peer).await,
                None => Ok(acp::Identity::Anonymous),
            }
        };
        let proved = match &self.network {
            Some(network) => network.hand_off(challenge).await,
            None => Some(challenge().await),
        };
        proved.unwrap_or(Err(Unproved))
    }
}
