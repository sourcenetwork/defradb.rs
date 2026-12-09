//! What travels in a link's frames: each side's hello and identity proof,
//! then pinc's datagrams.
//!
//! A device's advertisement only claims a node. Before a link carries a
//! datagram, each side sends a hello (a fresh nonce and the node it is) and
//! then proves that node by signing the link's handshake with its Ed25519
//! key: both nonces and both nodes, the opener's first. Both ends compute
//! the same bytes, so a proof checks only on a link with that same pair of
//! nonces: a device relaying between two nodes can make a link ready only
//! by passing the whole handshake on, both ways. The opener proves first;
//! the acceptor proves once the opener's proof checked. A link is ready,
//! and known to the table by its peer, only once the other side's proof
//! checks; pinc's own handshake then runs over it as over any path.
//! Modeled in `proofs/tla/ProximityLinkHandshake.tla`.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use pinc::NodeId;
use pinc_crypto::IdentityAlg;
use rand::rngs::SysRng;
use rand::TryRng;

const HELLO: u8 = 1;
const PROOF: u8 = 2;
const DATAGRAM: u8 = 3;

/// What a proof signs: this context, then the link's [`Handshake`].
const CONTEXT: &[u8] = b"defra-pinc/local-link-proof/2";

/// A message on a link.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Message<'a> {
    Hello { nonce: [u8; 32], node: [u8; 32] },
    Proof { signature: [u8; 64] },
    Datagram(&'a [u8]),
}

impl<'a> Message<'a> {
    /// The message a frame body carries, or `None` for a body that is none.
    pub fn parse(body: &'a [u8]) -> Option<Self> {
        let (kind, rest) = body.split_first()?;
        match *kind {
            HELLO if rest.len() == 64 => {
                let mut nonce = [0; 32];
                let mut node = [0; 32];
                nonce.copy_from_slice(&rest[..32]);
                node.copy_from_slice(&rest[32..]);
                Some(Self::Hello { nonce, node })
            }
            PROOF if rest.len() == 64 => {
                let mut signature = [0; 64];
                signature.copy_from_slice(rest);
                Some(Self::Proof { signature })
            }
            DATAGRAM if !rest.is_empty() => Some(Self::Datagram(rest)),
            _ => None,
        }
    }

    /// The frame body.
    pub fn body(&self) -> Vec<u8> {
        match self {
            Self::Hello { nonce, node } => {
                let mut body = Vec::with_capacity(65);
                body.push(HELLO);
                body.extend_from_slice(nonce);
                body.extend_from_slice(node);
                body
            }
            Self::Proof { signature } => {
                let mut body = Vec::with_capacity(65);
                body.push(PROOF);
                body.extend_from_slice(signature);
                body
            }
            Self::Datagram(datagram) => {
                let mut body = Vec::with_capacity(1 + datagram.len());
                body.push(DATAGRAM);
                body.extend_from_slice(datagram);
                body
            }
        }
    }
}

/// A fresh nonce, or `None` when the system has no randomness to give.
pub(super) fn nonce() -> Option<[u8; 32]> {
    let mut nonce = [0; 32];
    SysRng.try_fill_bytes(&mut nonce).ok()?;
    Some(nonce)
}

/// One link's handshake, as the node at one end sees it.
pub(super) struct Handshake<'a> {
    /// Whether this node opened the link.
    pub opened: bool,
    pub my_nonce: &'a [u8; 32],
    pub their_nonce: &'a [u8; 32],
    pub me: &'a NodeId,
    /// The node the other side's hello named.
    pub them: &'a [u8; 32],
}

impl Handshake<'_> {
    /// The bytes both ends sign: the opener's nonce, the acceptor's nonce,
    /// the opener, the acceptor. Where the signer's node sits says which
    /// side it is, so a proof made as one side never checks as the other.
    fn transcript(&self) -> Vec<u8> {
        let (opener_nonce, acceptor_nonce, opener, acceptor) = if self.opened {
            (self.my_nonce, self.their_nonce, &self.me.bytes, self.them)
        } else {
            (self.their_nonce, self.my_nonce, self.them, &self.me.bytes)
        };
        let mut message = Vec::with_capacity(CONTEXT.len() + 128);
        message.extend_from_slice(CONTEXT);
        message.extend_from_slice(opener_nonce);
        message.extend_from_slice(acceptor_nonce);
        message.extend_from_slice(opener);
        message.extend_from_slice(acceptor);
        message
    }

    /// This node's proof on the link.
    pub fn prove(&self, key: &SigningKey) -> [u8; 64] {
        key.sign(&self.transcript()).to_bytes()
    }

    /// The node the other side's proof proves, when `them` signed this same
    /// handshake.
    pub fn check(&self, signature: &[u8; 64]) -> Option<NodeId> {
        let key = VerifyingKey::from_bytes(self.them).ok()?;
        key.verify(&self.transcript(), &Signature::from_bytes(signature))
            .ok()?;
        Some(NodeId {
            alg: IdentityAlg::Ed25519,
            bytes: *self.them,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(seed: u8) -> (SigningKey, NodeId) {
        let key = SigningKey::from_bytes(&[seed; 32]);
        let node = NodeId {
            alg: IdentityAlg::Ed25519,
            bytes: key.verifying_key().to_bytes(),
        };
        (key, node)
    }

    fn handshake<'a>(
        opened: bool,
        my_nonce: &'a [u8; 32],
        their_nonce: &'a [u8; 32],
        me: &'a NodeId,
        them: &'a NodeId,
    ) -> Handshake<'a> {
        Handshake {
            opened,
            my_nonce,
            their_nonce,
            me,
            them: &them.bytes,
        }
    }

    #[test]
    fn a_proof_names_the_node_whose_key_signed_it() {
        let (a_key, a) = identity(1);
        let (b_key, b) = identity(2);
        let (a_nonce, b_nonce) = (nonce().unwrap(), nonce().unwrap());
        let at_a = handshake(true, &a_nonce, &b_nonce, &a, &b);
        let at_b = handshake(false, &b_nonce, &a_nonce, &b, &a);
        assert_eq!(at_b.check(&at_a.prove(&a_key)), Some(a));
        assert_eq!(at_a.check(&at_b.prove(&b_key)), Some(b));
    }

    #[test]
    fn a_proof_for_another_nonce_or_claimed_node_fails() {
        let (a_key, a) = identity(1);
        let (_, b) = identity(2);
        let (_, c) = identity(3);
        let signature = handshake(true, &[7; 32], &[8; 32], &a, &b).prove(&a_key);
        assert!(handshake(false, &[9; 32], &[7; 32], &b, &a)
            .check(&signature)
            .is_none());
        assert!(handshake(false, &[8; 32], &[9; 32], &b, &a)
            .check(&signature)
            .is_none());
        assert!(handshake(false, &[8; 32], &[7; 32], &b, &c)
            .check(&signature)
            .is_none());
        assert!(handshake(false, &[8; 32], &[7; 32], &c, &a)
            .check(&signature)
            .is_none());
    }

    #[test]
    fn a_proof_relayed_from_another_link_fails() {
        // A device in range of a and b hands b a's nonce in a hello naming
        // a, then gives a b's proof on a link of its own, under a nonce of
        // its own choosing: b's proof names b's nonce, which is not it.
        let (_, a) = identity(1);
        let (b_key, b) = identity(2);
        let (a_nonce, b_nonce, relay_nonce) = ([1; 32], [2; 32], [3; 32]);
        let at_b = handshake(false, &b_nonce, &a_nonce, &b, &a);
        let relayed = at_b.prove(&b_key);
        let at_a = handshake(true, &a_nonce, &relay_nonce, &a, &b);
        assert!(at_a.check(&relayed).is_none());
    }

    #[test]
    fn a_proof_made_as_one_side_never_checks_as_the_other() {
        // Both ends opened a link to the device with the same two nonces:
        // a's proof as opener is not the acceptor's proof b expects.
        let (a_key, a) = identity(1);
        let (_, b) = identity(2);
        let signature = handshake(true, &[1; 32], &[2; 32], &a, &b).prove(&a_key);
        assert!(handshake(true, &[2; 32], &[1; 32], &b, &a)
            .check(&signature)
            .is_none());
    }

    #[test]
    fn messages_round_trip_and_malformed_bodies_are_none() {
        let datagram = [5u8; 1200];
        for message in [
            Message::Hello {
                nonce: [1; 32],
                node: [2; 32],
            },
            Message::Proof { signature: [3; 64] },
            Message::Datagram(&datagram),
        ] {
            assert_eq!(Message::parse(&message.body()), Some(message));
        }
        for body in [
            &[][..],
            &[HELLO, 1][..],
            &[PROOF][..],
            &[DATAGRAM][..],
            &[9, 9][..],
        ] {
            assert_eq!(Message::parse(body), None);
        }
    }
}
