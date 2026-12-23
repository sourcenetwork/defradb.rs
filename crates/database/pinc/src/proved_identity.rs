//! A peer's proved identity, kept on the connection it was proved over: the
//! identity challenge runs once per connection, and its answer goes when the
//! connection closes, so a peer that comes back as another identity proves
//! itself again.

use pinc::{Hosted, NodeId};

use super::command::KnownIdentity;
use super::endpoint::Node;

impl<H> Node<H>
where
    H: Hosted + 'static,
{
    /// What `peer` proved over the connections still open to it.
    pub(super) fn known_identity(&self, peer: &NodeId) -> KnownIdentity {
        let peers = self.peers.borrow();
        let Some(links) = peers.get(peer) else {
            return KnownIdentity::NotConnected;
        };
        let mut open = links
            .iter()
            .rev()
            .filter(|link| link.connection.close_reason().is_none());
        let Some(newest) = open.next() else {
            return KnownIdentity::NotConnected;
        };
        let proved = std::iter::once(newest)
            .chain(open)
            .find_map(|link| link.proved.clone());
        match proved {
            Some(did) => KnownIdentity::Proved(did),
            None => KnownIdentity::Unproved {
                link: newest.serial,
            },
        }
    }

    /// Keep what `peer` proved on connection `link`, when it is still held.
    pub(super) fn remember_identity(&self, peer: &NodeId, link: u64, did: Option<identity::Did>) {
        let mut peers = self.peers.borrow_mut();
        if let Some(held) = peers
            .get_mut(peer)
            .and_then(|links| links.iter_mut().find(|held| held.serial == link))
        {
            held.proved = Some(did);
        }
    }
}
