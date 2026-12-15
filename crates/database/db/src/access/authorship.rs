//! Who writes a document block or a relationship operation under a document
//! policy, and which key signs it. This is the one place node attestation is
//! decided, on both sides:
//!
//! - writing: the caller's own key when the request carries it or the
//!   process holds it, and the caller is the author; otherwise the node's
//!   key, and the node attests that the authenticated caller is the author
//!   (the caller's DID is written in the block); an anonymous request is
//!   written by the node as its own author. Without any key the write is
//!   refused: signatures are mandatory under a policy.
//! - reading: a block's author is its verified signer, or the caller it
//!   attests when it was signed by this node itself. An attestation by any
//!   other key is not accepted.
//!
//! A signed record (a policy revision, a collection version, a bump) follows
//! the same rule with its owner in the author's place: the owner is the
//! authenticated caller, and the node owns a record only for a request with
//! no identity. A record the node signs for its caller is attested: its
//! signer is not its owner.

use defra_core::RequestContext;
use storage::corekv::Store;

use crate::access::signed::Signer;
use crate::database::DB;

/// The key a write is signed with, and the caller it is attested for.
#[derive(Clone)]
pub(crate) struct Authorship {
    pub(crate) signer: Signer,
    pub(crate) attested: Option<String>,
}

impl Authorship {
    /// `context`, signing with this key and attesting for this caller. A
    /// request's choice not to sign does not hold under a policy.
    pub(crate) fn apply(&self, context: &RequestContext) -> RequestContext {
        context
            .clone()
            .with_signing_override(None)
            .with_signing(Some(self.signer.config().clone()))
            .with_attested(self.attested.clone())
    }
}

/// Why a write under a document policy has no author.
#[derive(Debug, thiserror::Error)]
#[error("a block of a collection with a document policy must be signed, but the node holds no key for {0} and has no identity of its own")]
pub struct NoAuthor(pub String);

impl<S> DB<S>
where
    S: Store,
{
    /// The authorship of a write in `context` under a document policy.
    pub(crate) fn authorship(&self, context: &RequestContext) -> Result<Authorship, NoAuthor> {
        let caller = context.identity().filter(|did| !did.is_empty());
        let own = context
            .signing()
            .cloned()
            .and_then(Signer::from_config)
            .filter(|signer| caller == Some(signer.did()))
            .or_else(|| {
                caller
                    .and_then(defra_core::signing::get_identity)
                    .and_then(Signer::from_config)
                    .filter(|signer| caller == Some(signer.did()))
            });
        if let Some(signer) = own {
            return Ok(Authorship {
                signer,
                attested: None,
            });
        }
        let node = self
            .node_identity()
            .and_then(|identity| Signer::from_identity(&identity))
            .ok_or_else(|| NoAuthor(caller.unwrap_or("the caller").to_owned()))?;
        let attested = caller
            .filter(|caller| *caller != node.did())
            .map(str::to_owned);
        Ok(Authorship {
            signer: node,
            attested,
        })
    }
}

/// Who publishes a signed record (a policy revision, a collection version, a
/// bump): its owner, the authenticated caller, and the key that signs it, the
/// caller's own or the node's. The node owns a record only when the request
/// has no identity. A record whose signer is not its owner is attested by the
/// node, and only the attesting node accepts it.
#[derive(Clone)]
pub(crate) struct Publisher {
    pub(crate) signer: Signer,
    pub(crate) owner: String,
}

impl<S> DB<S>
where
    S: Store,
{
    /// The publisher of a record a request in `context` publishes.
    pub(crate) fn publisher(&self, context: &RequestContext) -> Result<Publisher, NoAuthor> {
        let authorship = self.authorship(context)?;
        let owner = authorship
            .attested
            .unwrap_or_else(|| authorship.signer.did().to_owned());
        Ok(Publisher {
            signer: authorship.signer,
            owner,
        })
    }
}

/// The author of a block signed by `signer` naming `attested`, as this node
/// reads it; `None` when the attestation is not one this node made.
pub(crate) fn read_author(
    signer: &str,
    attested: Option<&str>,
    node: Option<&str>,
) -> Option<String> {
    match attested {
        None => Some(signer.to_owned()),
        Some(caller) if node == Some(signer) => Some(caller.to_owned()),
        Some(_) => None,
    }
}
