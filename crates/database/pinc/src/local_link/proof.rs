//! What travels in a link's frames: each side's hello and identity proof,
//! then pinc's datagrams.
//!
//! A device's advertisement only claims a node. Before a link carries a
//! datagram, each side sends a hello (a fresh nonce and the node it is) and
//! then proves that node by signing the link's handshake with its identity
//! key: both nonces and both nodes, the opener's first. Both ends compute
//! the same bytes, so a proof checks only on a link with that same pair of
//! nonces: a device relaying between two nodes can make a link ready only
//! by passing the whole handshake on, both ways. The opener proves first;
//! the acceptor proves once the opener's proof checked. A link is ready,
//! and known to the table by its peer, only once the other side's proof
//! checks; pinc's own handshake then runs over it as over any path.
//! Modeled in `proofs/tla/ProximityLinkHandshake.tla`.

use pinc::NodeId;
use pinc_crypto::identity::verify_node;
use pinc_crypto::{CryptoError, IdentityAlg, Keypair};
use rand::rngs::SysRng;
use rand::TryRng;

const HELLO: u8 = 1;
const PROOF: u8 = 2;
const DATAGRAM: u8 = 3;
const HYBRID_HELLO: u8 = 4;
const HYBRID_PROOF: u8 = 5;

/// What a proof signs: this context, then the link's [`Handshake`].
const CONTEXT: &[u8] = b"defra-pinc/local-link-proof/2";
const HYBRID_CONTEXT: &[u8] = b"defra-pinc/local-link-proof/3";
const HYBRID_PROOF_LEN: usize =
    IdentityAlg::Hybrid.public_key_len() + IdentityAlg::Hybrid.signature_len();

/// A message on a link.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Message<'a> {
    Hello { nonce: [u8; 32], node: NodeId },
    Proof { signature: &'a [u8] },
    Datagram(&'a [u8]),
}

impl<'a> Message<'a> {
    /// The message a frame body carries, or `None` for a body that is none.
    pub fn parse(body: &'a [u8]) -> Option<Self> {
        let (kind, rest) = body.split_first()?;
        match *kind {
            HELLO | HYBRID_HELLO if rest.len() == 64 => {
                let mut nonce = [0; 32];
                let mut node = [0; 32];
                nonce.copy_from_slice(&rest[..32]);
                let alg = if *kind == HELLO {
                    IdentityAlg::Ed25519
                } else {
                    IdentityAlg::Hybrid
                };
                node.copy_from_slice(&rest[32..]);
                Some(Self::Hello {
                    nonce,
                    node: NodeId { alg, bytes: node },
                })
            }
            PROOF if rest.len() == 64 => Some(Self::Proof { signature: rest }),
            HYBRID_PROOF if rest.len() == HYBRID_PROOF_LEN => Some(Self::Proof { signature: rest }),
            DATAGRAM if !rest.is_empty() => Some(Self::Datagram(rest)),
            _ => None,
        }
    }

    /// The frame body.
    pub fn body(&self) -> Vec<u8> {
        match self {
            Self::Hello { nonce, node } => {
                let mut body = Vec::with_capacity(65);
                body.push(if node.alg == IdentityAlg::Ed25519 {
                    HELLO
                } else {
                    HYBRID_HELLO
                });
                body.extend_from_slice(nonce);
                body.extend_from_slice(&node.bytes);
                body
            }
            Self::Proof { signature } => {
                let mut body = Vec::with_capacity(1 + signature.len());
                body.push(if signature.len() == 64 {
                    PROOF
                } else {
                    HYBRID_PROOF
                });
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
    pub them: &'a NodeId,
}

impl Handshake<'_> {
    /// The bytes both ends sign: the opener's nonce, the acceptor's nonce,
    /// the opener, the acceptor. Where the signer's node sits says which
    /// side it is, so a proof made as one side never checks as the other.
    fn transcript(&self) -> Vec<u8> {
        let (opener_nonce, acceptor_nonce, opener, acceptor) = if self.opened {
            (self.my_nonce, self.their_nonce, self.me, self.them)
        } else {
            (self.their_nonce, self.my_nonce, self.them, self.me)
        };
        let tagged = opener.alg != IdentityAlg::Ed25519 || acceptor.alg != IdentityAlg::Ed25519;
        let context = if tagged { HYBRID_CONTEXT } else { CONTEXT };
        let mut message = Vec::with_capacity(context.len() + 130);
        message.extend_from_slice(context);
        message.extend_from_slice(opener_nonce);
        message.extend_from_slice(acceptor_nonce);
        if tagged {
            message.push(opener.alg.tag());
        }
        message.extend_from_slice(&opener.bytes);
        if tagged {
            message.push(acceptor.alg.tag());
        }
        message.extend_from_slice(&acceptor.bytes);
        message
    }

    /// This node's proof on the link.
    pub fn prove(&self, key: &Keypair) -> Result<Vec<u8>, CryptoError> {
        let key_len = if self.me.alg == IdentityAlg::Ed25519 {
            0
        } else {
            self.me.alg.public_key_len()
        };
        let mut proof = vec![0; key_len + self.me.alg.signature_len()];
        if key_len != 0 {
            key.public_key(&mut proof[..key_len])?;
        }
        key.sign(&self.transcript(), &mut proof[key_len..])?;
        Ok(proof)
    }

    /// The node the other side's proof proves, when `them` signed this same
    /// handshake.
    pub fn check(&self, proof: &[u8]) -> Option<NodeId> {
        let (key, signature) = match self.them.alg {
            IdentityAlg::Ed25519 if proof.len() == 64 => (&self.them.bytes[..], proof),
            IdentityAlg::Hybrid if proof.len() == HYBRID_PROOF_LEN => {
                proof.split_at(IdentityAlg::Hybrid.public_key_len())
            }
            _ => return None,
        };
        verify_node(self.them, key, &self.transcript(), signature).ok()?;
        Some(*self.them)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(seed: u8) -> (Keypair, NodeId) {
        let key = Keypair::from_seed(IdentityAlg::Ed25519, &[seed; 32]).unwrap();
        let node = key.node_id();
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
            them,
        }
    }

    #[test]
    fn a_proof_names_the_node_whose_key_signed_it() {
        let (a_key, a) = identity(1);
        let (b_key, b) = identity(2);
        let (a_nonce, b_nonce) = (nonce().unwrap(), nonce().unwrap());
        let at_a = handshake(true, &a_nonce, &b_nonce, &a, &b);
        let at_b = handshake(false, &b_nonce, &a_nonce, &b, &a);
        assert_eq!(at_b.check(&at_a.prove(&a_key).unwrap()), Some(a));
        assert_eq!(at_a.check(&at_b.prove(&b_key).unwrap()), Some(b));
    }

    #[test]
    fn a_proof_for_another_nonce_or_claimed_node_fails() {
        let (a_key, a) = identity(1);
        let (_, b) = identity(2);
        let (_, c) = identity(3);
        let signature = handshake(true, &[7; 32], &[8; 32], &a, &b)
            .prove(&a_key)
            .unwrap();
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
        let relayed = at_b.prove(&b_key).unwrap();
        let at_a = handshake(true, &a_nonce, &relay_nonce, &a, &b);
        assert!(at_a.check(&relayed).is_none());
    }

    #[test]
    fn a_proof_made_as_one_side_never_checks_as_the_other() {
        // Both ends opened a link to the device with the same two nonces:
        // a's proof as opener is not the acceptor's proof b expects.
        let (a_key, a) = identity(1);
        let (_, b) = identity(2);
        let signature = handshake(true, &[1; 32], &[2; 32], &a, &b)
            .prove(&a_key)
            .unwrap();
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
                node: identity(2).1,
            },
            Message::Proof {
                signature: &[3; 64],
            },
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

    #[test]
    #[mantra_macros::req_test("defra.proximity.identity")]
    fn hybrid_link_proofs_bind_the_key_and_both_signature_halves() {
        let a = crate::identity::PincIdentity::from_seeds(&crate::PeerSeeds::from_arrays(
            [1; 32], [3; 32],
        ))
        .unwrap();
        let b = crate::identity::PincIdentity::from_seeds(&crate::PeerSeeds::from_arrays(
            [2; 32], [4; 32],
        ))
        .unwrap();
        let (a_id, b_id) = (a.keypair().node_id(), b.keypair().node_id());
        let sender = handshake(true, &[3; 32], &[4; 32], &a_id, &b_id);
        let receiver = handshake(false, &[4; 32], &[3; 32], &b_id, &a_id);
        let proof = sender.prove(a.keypair()).unwrap();
        assert_eq!(receiver.check(&proof), Some(a_id));

        let key_len = IdentityAlg::Hybrid.public_key_len();
        for offset in [0, key_len, key_len + IdentityAlg::Ed25519.signature_len()] {
            let mut invalid = proof.clone();
            invalid[offset] ^= 1;
            assert_eq!(receiver.check(&invalid), None, "changed byte {offset}");
        }
        let mut wrong_key = proof.clone();
        wrong_key[..key_len].copy_from_slice(b.public_key());
        assert_eq!(receiver.check(&wrong_key), None);
        assert_eq!(receiver.check(&proof[..proof.len() - 1]), None);
        let mut oversized = proof.clone();
        oversized.push(0);
        assert_eq!(receiver.check(&oversized), None);

        let wrong_algorithm = NodeId {
            alg: IdentityAlg::Ed25519,
            ..a_id
        };
        let receiver = handshake(false, &[4; 32], &[3; 32], &b_id, &wrong_algorithm);
        assert_eq!(receiver.check(&proof), None);

        for message in [
            Message::Hello {
                nonce: [3; 32],
                node: a_id,
            },
            Message::Proof { signature: &proof },
        ] {
            let body = message.body();
            assert!(body.len() <= super::super::frame::MAX_FRAME);
            assert_eq!(Message::parse(&body), Some(message));
            assert_eq!(Message::parse(&body[..body.len() - 1]), None);
            let mut oversized = body;
            oversized.push(0);
            assert_eq!(Message::parse(&oversized), None);
        }
    }

    #[test]
    fn legacy_link_messages_and_transcripts_keep_their_original_encoding() {
        let (key, a) = identity(1);
        let (_, b) = identity(2);
        let mut hello = vec![HELLO];
        hello.extend_from_slice(&[3; 32]);
        hello.extend_from_slice(&a.bytes);
        assert_eq!(
            Message::Hello {
                nonce: [3; 32],
                node: a
            }
            .body(),
            hello
        );
        let handshake = handshake(true, &[3; 32], &[4; 32], &a, &b);
        let mut transcript = CONTEXT.to_vec();
        transcript.extend_from_slice(&[3; 32]);
        transcript.extend_from_slice(&[4; 32]);
        transcript.extend_from_slice(&a.bytes);
        transcript.extend_from_slice(&b.bytes);
        assert_eq!(handshake.transcript(), transcript);
        let mut signature = [0; 64];
        key.sign(&transcript, &mut signature).unwrap();
        assert_eq!(handshake.prove(&key).unwrap(), signature);
    }
}
