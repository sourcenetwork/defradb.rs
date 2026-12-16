//! What a document's first block fixes about its create: the creator who
//! signed it, the collection it is in and the documents it links to through
//! its bound fields. Kept beside the creator binding, so a received create
//! naming something else is refused and one received before the block waits
//! for it.
//!
//! A node that may not read a document never receives its blocks, yet must
//! judge its create. So a create travels to a peer with the first composite
//! block and its signature block, which bind the DocID to the signer and name
//! the collection; the field values, and so the links, stay with readers.

use cid::Cid;
use defra_core::block::{Block, CrdtDelta, Signature};
use serde::{Deserialize, Serialize};

use super::body::{CreateBody, LinkBody};
use super::error::{store, Result};
use super::keys;
use super::store::{bind_creator, Stores};

/// A first block's collection and links, the links in (relation, object)
/// order. The links are unknown when the node holds only the composite
/// block, not the field blocks it links.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Created {
    pub(crate) collection: String,
    #[serde(default)]
    pub(crate) links: Option<Vec<LinkBody>>,
}

fn sorted(mut links: Vec<LinkBody>) -> Vec<LinkBody> {
    links.sort_by(|a, b| (&a.relation, &a.object).cmp(&(&b.relation, &b.object)));
    links
}

impl Created {
    pub(crate) fn new(collection: &str, links: &[acp::DerivedRelationship]) -> Self {
        let links = links
            .iter()
            .map(|link| LinkBody {
                relation: link.relation.clone(),
                object: link.target_doc_id.clone(),
                resource: link.target_resource.clone(),
            })
            .collect();
        Self {
            collection: collection.to_owned(),
            links: Some(sorted(links)),
        }
    }

    /// Why `create` cannot be the create of the document whose first block
    /// says `self`, if it cannot.
    pub(crate) fn contradicts(&self, create: &CreateBody) -> Option<String> {
        if create.collection != self.collection {
            return Some(format!(
                "it creates document {} in collection {}, but the document's first block is in collection {}",
                create.object, create.collection, self.collection
            ));
        }
        match &self.links {
            Some(links) if *links != sorted(create.links.clone()) => Some(format!(
                "it links document {} to other documents than the document's first block does",
                create.object
            )),
            _ => None,
        }
    }
}

/// What the first block of `object` fixed, once the node holds that block.
pub(crate) async fn created_of(
    stores: &Stores,
    policy_id: &str,
    object: &str,
) -> Result<Option<Created>> {
    let Some(bytes) = stores
        .systemstore
        .get_parts(&keys::created(policy_id, object), &[])
        .await
        .map_err(store)?
    else {
        return Ok(None);
    };
    serde_ipld_dagcbor::from_slice(&bytes)
        .map(Some)
        .map_err(|e| super::RelationshipError::Judge {
            policy_id: policy_id.to_owned(),
            reason: format!("the first block record of {object} does not decode: {e}"),
        })
}

/// Bind `object` to `creator`, the signer of its first block, and keep what
/// that block fixes: blind puts of values the DocID already commits to. What
/// a full first block fixed is never replaced by what a bare one does.
pub(crate) async fn bind_first_block(
    stores: &Stores,
    policy_id: &str,
    object: &str,
    creator: &str,
    created: &Created,
) -> Result<()> {
    if created.links.is_none() {
        if let Some(held) = created_of(stores, policy_id, object).await? {
            if held.links.is_some() {
                return Ok(());
            }
        }
    }
    bind_creator(stores, policy_id, object, creator).await?;
    let bytes =
        serde_ipld_dagcbor::to_vec(created).map_err(|e| super::RelationshipError::Judge {
            policy_id: policy_id.to_owned(),
            reason: format!("the first block record of {object} does not encode: {e}"),
        })?;
    stores
        .systemstore
        .set(&keys::created(policy_id, object), &bytes)
        .await
        .map_err(store)
}

/// A document's first composite block and its signature block, as a create
/// travels with them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirstBlock {
    #[serde(with = "serde_bytes")]
    pub composite: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub signature: Vec<u8>,
}

/// Keep `first`, the first block of `object`, so the node can send it with
/// the document's create.
pub(crate) async fn keep_first_block(
    stores: &Stores,
    policy_id: &str,
    object: &str,
    first: &FirstBlock,
) -> Result<()> {
    let bytes = serde_ipld_dagcbor::to_vec(first).map_err(|e| super::RelationshipError::Judge {
        policy_id: policy_id.to_owned(),
        reason: format!("the first block of {object} does not encode: {e}"),
    })?;
    stores
        .systemstore
        .set(&keys::first_block(policy_id, object), &bytes)
        .await
        .map_err(store)
}

/// The first block of `object` the node keeps, if it keeps one.
pub(crate) async fn first_block_of(
    stores: &Stores,
    policy_id: &str,
    object: &str,
) -> Result<Option<FirstBlock>> {
    let Some(bytes) = stores
        .systemstore
        .get_parts(&keys::first_block(policy_id, object), &[])
        .await
        .map_err(store)?
    else {
        return Ok(None);
    };
    Ok(serde_ipld_dagcbor::from_slice(&bytes).ok())
}

/// The first block `cid` of a document, with its signature block, read from
/// the blockstore of `stores`.
pub(crate) async fn first_block_at(stores: &Stores, cid: &Cid) -> Result<Option<FirstBlock>> {
    let Some(composite) = stores
        .blockstore
        .get(&cid.to_bytes())
        .await
        .map_err(store)?
    else {
        return Ok(None);
    };
    let Ok(block) = Block::from_dag_cbor(&composite) else {
        return Ok(None);
    };
    let Some(signature_cid) = block.signature else {
        return Ok(None);
    };
    let Some(signature) = stores
        .blockstore
        .get(&signature_cid.to_bytes())
        .await
        .map_err(store)?
    else {
        return Ok(None);
    };
    Ok(Some(FirstBlock {
        composite: composite.to_vec(),
        signature: signature.to_vec(),
    }))
}

/// What a bare first block shows: the document it starts, its author (its
/// signer, or the caller `node` attested it for) and the collection version
/// it was written under. A block another node attested is refused. `Err` with the reason when
/// it is not a signed first block.
pub(crate) fn read_first_block(
    first: &FirstBlock,
    node: Option<&str>,
) -> std::result::Result<(String, String, String), String> {
    let cid = defra_core::block::generate_cid_from_bytes(&first.composite)
        .map_err(|e| format!("a first block is not a block: {e}"))?;
    let block = Block::from_dag_cbor(&first.composite)
        .map_err(|e| format!("first block {cid} does not decode: {e}"))?;
    let CrdtDelta::Composite(payload) = &block.delta else {
        return Err(format!("first block {cid} is not a composite block"));
    };
    if !block.heads.as_deref().is_none_or(<[Cid]>::is_empty) {
        return Err(format!("block {cid} is not a document's first block"));
    }
    let signature = Signature::from_dag_cbor(&first.signature)
        .map_err(|e| format!("the signature of first block {cid} does not decode: {e}"))?;
    let signature_cid = defra_core::block::generate_cid_from_bytes(&first.signature)
        .map_err(|e| format!("the signature of first block {cid} is not a block: {e}"))?;
    if block.signature != Some(signature_cid) {
        return Err(format!("first block {cid} names another signature block"));
    }
    let signer = crate::block::verify::verified_signature_signer_did(&block, &signature)
        .map_err(|e| format!("the signature of first block {cid} does not verify: {e}"))?;
    let doc_id = crate::block::builder::derive_doc_id(&cid);
    let Some(author) =
        crate::access::authorship::read_author(&signer, block.attested.as_deref(), node)
    else {
        return Err(
            crate::access::documents::DocumentError::ForeignAttestation {
                doc_id,
                cid: cid.to_string(),
                attested: block.attested.clone().unwrap_or_default(),
                signer,
            }
            .to_string(),
        );
    };
    Ok((doc_id, author, payload.collection_version_id.clone()))
}
