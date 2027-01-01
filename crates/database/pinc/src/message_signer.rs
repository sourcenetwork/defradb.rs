//! Signing and checking messages whose signature is required
//! ([`SignedMessage`]), with the node's hybrid pinc identity.

use p2p::error::Error;
use p2p::message::{signing_bytes, SignedMessage};
use p2p::transport::PeerId;
use pinc_crypto::IdentityAlg;

use super::identity::PincIdentity;
use super::seed::PeerSeeds;
use super::Result;

/// Signs messages as this node: its peer ID, its public key and signatures
/// by its key, the identity its pinc connections authenticate.
#[derive(Clone)]
pub struct MessageSigner {
    identity: PincIdentity,
}

impl MessageSigner {
    /// The signer of the node whose two stored seeds are `seeds`.
    pub fn from_seeds(seeds: &PeerSeeds) -> Result<Self> {
        Ok(Self {
            identity: PincIdentity::from_seeds(seeds)?,
        })
    }

    pub(super) fn new(identity: PincIdentity) -> Self {
        Self { identity }
    }

    /// The peer ID the messages name as their sender.
    pub fn peer_id(&self) -> &PeerId {
        self.identity.peer_id()
    }

    /// Writes the signer's three fields into `message`: its sender, its
    /// public key, and its signature over the message written without its
    /// `Signature` key.
    pub fn sign<M>(&self, message: &mut M) -> Result<()>
    where
        M: SignedMessage,
    {
        message.set_signer(
            self.identity.peer_id().to_string(),
            self.identity.public_key().to_vec(),
            Vec::new(),
        );
        let bytes = signing_bytes(message)?;
        let mut signature = vec![0; IdentityAlg::Hybrid.signature_len()];
        let len = self
            .identity
            .keypair()
            .sign(&bytes, &mut signature)
            .map_err(|error| Error::Transport(format!("pinc signing failed: {error}")))?;
        signature.truncate(len);
        message.replace_signature(signature);
        Ok(())
    }
}

/// Checks that `message` came from `peer`, the peer its connection
/// authenticated: it names `peer` as its sender, its public key is `peer`'s,
/// and its signature, which must be there, verifies over the message written
/// without its `Signature` key. The key is so bound to the sender: a peer
/// that signs with a key of its own under another node's `SenderID` fails
/// (`defra.view.sync.messages_signed`). A message that fails is to be taken
/// as never received.
pub fn verify_signed<M>(peer: &PeerId, message: &mut M) -> Result<()>
where
    M: SignedMessage,
{
    if message.sender_id() != peer.as_str() {
        return Err(Error::Transport(format!(
            "transport peer {peer} did not match signed sender {}",
            message.sender_id()
        ))
        .into());
    }
    if message.signature().is_empty() {
        return Err(Error::MissingSignature.into());
    }
    let node = pinc::node_from_str(peer.as_str()).map_err(|_| Error::PubkeyPeerIdMismatch)?;
    if !node.matches(node.alg, message.pubkey()) {
        return Err(Error::PubkeyPeerIdMismatch.into());
    }
    let bytes = signing_bytes(message)?;
    pinc_crypto::identity::verify_node(&node, message.pubkey(), &bytes, message.signature())
        .map_err(|error| match error {
            pinc_crypto::CryptoError::NodeIdMismatch => Error::PubkeyPeerIdMismatch,
            pinc_crypto::CryptoError::InvalidPublicKey => Error::PublicKeyDecode(error.to_string()),
            _ => Error::InvalidSignature,
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use p2p::message::ProllyRootRequest;

    use super::*;

    fn signer(seed: u8) -> MessageSigner {
        MessageSigner::from_seeds(&PeerSeeds::from_arrays([seed; 32], [seed; 32])).unwrap()
    }

    #[test]
    #[mantra_macros::req_test("defra.view.sync.messages_signed")]
    fn a_signed_message_verifies_from_its_signer() {
        let signer = signer(1);
        let mut message = ProllyRootRequest::new(vec![1, 2, 3]);
        signer.sign(&mut message).unwrap();
        verify_signed(signer.peer_id(), &mut message).unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.view.sync.messages_signed")]
    fn a_missing_empty_or_altered_signature_is_refused() {
        let signer = signer(1);
        let peer = signer.peer_id().clone();
        let mut unsigned = ProllyRootRequest::new(vec![1]);
        unsigned.set_signer(peer.to_string(), Vec::new(), Vec::new());
        assert!(verify_signed(&peer, &mut unsigned).is_err());

        let mut empty = ProllyRootRequest::new(vec![1]);
        signer.sign(&mut empty).unwrap();
        empty.replace_signature(Vec::new());
        assert!(verify_signed(&peer, &mut empty).is_err());

        let mut altered = ProllyRootRequest::new(vec![1]);
        signer.sign(&mut altered).unwrap();
        let mut signature = altered.replace_signature(Vec::new());
        signature[0] ^= 1;
        altered.replace_signature(signature);
        assert!(verify_signed(&peer, &mut altered).is_err());

        let mut changed = ProllyRootRequest::new(vec![1]);
        signer.sign(&mut changed).unwrap();
        changed.tree = vec![2];
        assert!(verify_signed(&peer, &mut changed).is_err());
    }

    #[test]
    #[mantra_macros::req_test("defra.view.sync.messages_signed")]
    fn a_key_of_its_own_under_another_nodes_sender_is_refused() {
        let forger = signer(2);
        let victim = signer(1);
        let mut message = ProllyRootRequest::new(vec![1]);
        message.set_signer(
            victim.peer_id().to_string(),
            forger.identity.public_key().to_vec(),
            Vec::new(),
        );
        let bytes = signing_bytes(&mut message).unwrap();
        let mut signature = vec![0; IdentityAlg::Hybrid.signature_len()];
        let len = forger
            .identity
            .keypair()
            .sign(&bytes, &mut signature)
            .unwrap();
        signature.truncate(len);
        message.replace_signature(signature);
        assert!(verify_signed(victim.peer_id(), &mut message).is_err());
        assert!(verify_signed(forger.peer_id(), &mut message).is_err());
    }

    #[test]
    #[mantra_macros::req_test("defra.view.sync.messages_signed")]
    fn a_message_signed_by_another_peer_is_refused() {
        let mut message = ProllyRootRequest::new(vec![1]);
        signer(1).sign(&mut message).unwrap();
        assert!(verify_signed(signer(2).peer_id(), &mut message).is_err());
    }

    #[test]
    #[mantra_macros::req_test("defra.view.sync.messages_signed")]
    fn a_push_reply_counts_only_from_the_addressed_replicator() {
        let replicator = signer(1);
        let other = signer(2);
        let mut reply = p2p::message::ViewPushReply::new(None);
        other.sign(&mut reply).unwrap();
        assert!(verify_signed(replicator.peer_id(), &mut reply).is_err());
        verify_signed(other.peer_id(), &mut reply).unwrap();
    }
}
