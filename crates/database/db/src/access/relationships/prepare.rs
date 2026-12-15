//! Writing an operation: its two blocks built and signed before the
//! transaction that records it, over the heads the node held when it was
//! prepared. A transaction that runs again records the same operation: its
//! parents were held then and are held still, and an operation committed in
//! between is one it had not seen, which the rules handle as any concurrency.
//!
//! Where the operation is only known inside a transaction (a document's
//! create), its signatures are asked for as prepared inputs: the attempt
//! ends, the request signs them outside, and the next attempt finds them.

use cid::Cid;
use query::prepared::{PreparedInputKind, PreparedInputMemo, PreparedInputRequest};

use super::body::{
    body_cid, ActionBody, BlockBody, OperationBlock, OperationBody, OperationDocument,
};
use super::error::{RelationshipError, Result};
use super::intake::OperationBlocks;
use crate::access::signed::{SignedError, Signer};

/// An operation ready to record.
#[derive(Clone, Debug)]
pub(crate) struct Prepared {
    pub(crate) cid: Cid,
    pub(crate) author: String,
    pub(crate) blocks: OperationBlocks,
}

/// The two bodies of an operation, not signed yet.
pub(crate) struct Unsigned {
    document: OperationBody,
    block: BlockBody,
}

/// The operation `action` of `policy_id` by `author`, having seen `parents`.
pub(crate) fn unsigned(
    policy_id: &str,
    author: &str,
    action: ActionBody,
    mut parents: Vec<Cid>,
) -> Result<Unsigned> {
    parents.sort();
    parents.dedup();
    let document = OperationBody {
        policy: policy_id.to_owned(),
        author: author.to_owned(),
        action,
    };
    let operation = body_cid(&document).map_err(|source| RelationshipError::Signature {
        policy_id: policy_id.to_owned(),
        source,
    })?;
    Ok(Unsigned {
        block: BlockBody {
            policy: policy_id.to_owned(),
            operation,
            parents,
        },
        document,
    })
}

impl Unsigned {
    fn failed(&self, source: SignedError) -> RelationshipError {
        RelationshipError::Signature {
            policy_id: self.document.policy.clone(),
            source,
        }
    }

    /// Sign both bodies with `signer`'s key now, outside any transaction:
    /// the author's own, or the node's when it writes for an author whose
    /// key it does not hold.
    pub(crate) fn sign(self, signer: &Signer) -> Result<Prepared> {
        let document =
            OperationDocument::sign(self.document.clone(), signer).map_err(|e| self.failed(e))?;
        let block = OperationBlock::sign(self.block.clone(), signer).map_err(|e| self.failed(e))?;
        self.finish(document, block)
    }

    /// Sign both bodies with the signatures `memo` holds for them, when it
    /// holds both; otherwise the request for one that is missing, both being
    /// wanted, for the request to answer outside its transaction.
    pub(crate) fn sign_prepared(
        self,
        signer: &Signer,
        memo: &PreparedInputMemo,
    ) -> Result<std::result::Result<Prepared, PreparedInputRequest>> {
        let request = |bytes: Vec<u8>| -> Result<PreparedInputRequest> {
            let input = signer
                .request(bytes)
                .encode()
                .map_err(|e| self.failed(SignedError::Encode(e.to_string())))?;
            Ok(PreparedInputRequest::new(
                PreparedInputKind::Signature,
                input,
            ))
        };
        let document_request =
            request(OperationDocument::signed_bytes(&self.document).map_err(|e| self.failed(e))?)?;
        let block_request =
            request(OperationBlock::signed_bytes(&self.block).map_err(|e| self.failed(e))?)?;
        let document_value = memo.get_or_want(&document_request);
        let block_value = memo.get_or_want(&block_request);
        let (Some(document_value), Some(block_value)) = (document_value, block_value) else {
            return Ok(Err(document_request));
        };
        let document = OperationDocument {
            body: self.document.clone(),
            signature: signer.signature(document_value.to_vec()),
        };
        let block = OperationBlock {
            body: self.block.clone(),
            signature: signer.signature(block_value.to_vec()),
        };
        self.finish(document, block).map(Ok)
    }

    fn finish(&self, document: OperationDocument, block: OperationBlock) -> Result<Prepared> {
        let (_, document_bytes) = document.block().map_err(|e| self.failed(e))?;
        let (cid, block_bytes) = block.block().map_err(|e| self.failed(e))?;
        Ok(Prepared {
            cid,
            author: self.document.author.clone(),
            blocks: OperationBlocks {
                block: block_bytes,
                document: document_bytes,
            },
        })
    }
}

/// Build and sign, outside any transaction, the operation `action` of
/// `policy_id` by `author`, having seen `parents`.
pub(crate) fn prepare(
    policy_id: &str,
    author: &str,
    action: ActionBody,
    parents: Vec<Cid>,
    signer: &Signer,
) -> Result<Prepared> {
    unsigned(policy_id, author, action, parents)?.sign(signer)
}
