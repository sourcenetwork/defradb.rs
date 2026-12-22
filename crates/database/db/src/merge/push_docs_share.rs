//! Whether a replay or a retry may push a document to its replicator: the
//! serve gate the node's P2P peer bound decides, once per document, with the
//! peer's identity proved once per replay (`defra.acp.exchange.share`).

use p2p::transport::PeerId;
use storage::corekv::Store;

use crate::database::DB;

/// The share decisions of one replay or retry to one peer.
pub(crate) struct SendCheck<'a> {
    serve: Option<&'a p2p::access::ServeAcp>,
    peer_id: &'a PeerId,
    identity: Option<acp::Identity>,
}

impl<'a> SendCheck<'a> {
    pub(crate) fn new<S>(db: &'a DB<S>, peer_id: &'a PeerId) -> Self
    where
        S: Store,
    {
        Self {
            serve: db.send_gate(),
            peer_id,
            identity: None,
        }
    }

    /// Whether document `doc_id` of `collection_id` may be pushed to the
    /// peer: always, unless the gate alone decides who is sent it.
    pub(crate) async fn allows(&mut self, collection_id: &str, doc_id: &str) -> bool {
        let Some(serve) = self.serve else {
            return true;
        };
        let Some(meta) = serve.gate.document_meta(collection_id, doc_id).await else {
            return true;
        };
        if self.identity.is_none() {
            self.identity = Some(serve.identity_of(self.peer_id).await);
        }
        let identity = self.identity.as_ref().expect("identity set");
        serve.gate.may_read(identity, &meta).await
    }
}
