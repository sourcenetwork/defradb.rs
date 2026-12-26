//! Names a peer for the node API: the one place that turns the text a person
//! or an application gives into a client of that peer.

use defra_pinc::PincTransport;
use p2p::transport::PeerId;
use p2p::P2PTransport;

use super::RpcClient;

/// Why a peer could not be named.
#[derive(Debug, thiserror::Error)]
pub enum PeerNameError {
    /// The text is no peer ID, nor an address that names one.
    #[error(transparent)]
    Invalid(#[from] defra_pinc::Error),
    /// The peer is this node, which does not call itself over P2P.
    #[error("peer {0} is this node: it does not call itself over P2P")]
    Own(String),
}

/// Makes clients of other nodes' APIs for this node, on its transport.
#[derive(Clone)]
pub struct PeerDialer {
    transport: PincTransport,
    local: PeerId,
}

impl PeerDialer {
    pub fn new(transport: PincTransport) -> Self {
        let local = defra_pinc::canonical_peer_id(transport.local_peer_id());
        Self { transport, local }
    }

    /// A client of the peer `peer` names, which acts as the identity in
    /// `token`, a bearer token whose audience is the peer's ID; without one
    /// its calls are anonymous. `peer` is a peer ID, or an address
    /// `<peer ID>@<ip:port>,...` that the nodes dial when they share no
    /// connection, with `pinc://` before it or not. The text is read in any
    /// capitals, scheme included, and the ID kept is the canonical lowercase
    /// one the peer's token audience is checked against.
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "a name that is no peer, which an embedder reports as its own before any call"
        )
    )]
    pub fn client(&self, peer: &str, token: Option<String>) -> Result<RpcClient, PeerNameError> {
        let (id, addrs) = defra_pinc::parse_public_peer_addr(peer)?;
        if id == self.local {
            return Err(PeerNameError::Own(id.to_string()));
        }
        Ok(RpcClient::new(self.transport.clone(), id, addrs, token))
    }
}

#[cfg(test)]
#[path = "peer_dialer_tests.rs"]
mod tests;
