//! The shape of an operation, checked before anything is stored: both blocks
//! signed by one key, the collection block linking exactly the operation
//! document, both naming the policy, and the signer being the author (or the
//! node that wrote the operation for its authenticated caller). An operation
//! that fails is wrong on its own and is never stored.

use cid::Cid;

use super::body::{OperationBlock, OperationDocument};
use super::error::{RelationshipError, Result};

/// An operation's two blocks, encoded, as written or received.
#[derive(Clone, Debug)]
pub struct OperationBlocks {
    /// The signed collection block. Its CID is the operation's.
    pub block: Vec<u8>,
    /// The signed operation document.
    pub document: Vec<u8>,
}

/// An operation whose shape and signatures were checked.
#[derive(Clone, Debug)]
pub(super) struct Verified {
    pub(super) cid: Cid,
    pub(super) document_cid: Cid,
    pub(super) block: OperationBlock,
    pub(super) document: OperationDocument,
    pub(super) signer: String,
}

/// Check `blocks` as an operation of `policy_id`. `attesting` is the node
/// that may sign for an author whose key it does not hold: its own operations
/// only, never one received from elsewhere.
pub(super) fn verify(
    policy_id: &str,
    blocks: &OperationBlocks,
    attesting: Option<&str>,
) -> Result<Verified> {
    let signature = |source| RelationshipError::Signature {
        policy_id: policy_id.to_owned(),
        source,
    };
    let block = OperationBlock::decode(&blocks.block).map_err(signature)?;
    let document = OperationDocument::decode(&blocks.document).map_err(signature)?;
    let (cid, _) = block.block().map_err(signature)?;
    let (document_cid, _) = document.block().map_err(signature)?;
    let malformed = |reason: String| RelationshipError::Malformed {
        policy_id: policy_id.to_owned(),
        cid: cid.to_string(),
        reason,
    };
    let signer = block.signer().map_err(signature)?;
    let document_signer = document.signer().map_err(signature)?;
    if signer != document_signer {
        return Err(malformed(format!(
            "its collection block is signed by {signer} and its operation document by {document_signer}"
        )));
    }
    let body = super::body::body_cid(&document.body).map_err(signature)?;
    if block.body.operation != body {
        return Err(malformed(format!(
            "its collection block links {} and not its operation document {body}",
            block.body.operation
        )));
    }
    if block.body.policy != policy_id || document.body.policy != policy_id {
        return Err(malformed(format!(
            "it names policy {} and {}",
            block.body.policy, document.body.policy
        )));
    }
    let author = &document.body.author;
    if &signer != author && attesting != Some(signer.as_str()) {
        return Err(malformed(format!(
            "it is signed by {signer}, who is not its author {author}"
        )));
    }
    if block.body.parents.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(malformed(
            "its parents are not distinct and in CID order".to_owned(),
        ));
    }
    Ok(Verified {
        cid,
        document_cid,
        block,
        document,
        signer,
    })
}
