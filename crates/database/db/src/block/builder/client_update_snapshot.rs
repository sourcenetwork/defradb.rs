use cid::Cid;
use defra_core::block::{
    generate_cid_from_bytes, Block, CrdtDelta, Signature, IMMUTABLE_LINK_NAME,
};
use document::DocID;
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};

use super::ClientUpdateError;

/// A genesis composite's DocID, checked as its writer made it: the ID of the
/// block's identity view, which reads a Blob as its `{hash, size}` identity
/// whatever form the snapshot stores its bytes in.
fn genesis_doc_id(cid: &Cid, genesis: &Block, by_cid: &RapidHashMap<Cid, Block>) -> String {
    let identity_links = genesis
        .links
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter_map(|link| {
            let block = by_cid.get(&link.link)?;
            Some((link.link, super::identity_cid(block)?))
        });
    super::derive_genesis_doc_id(cid, genesis, identity_links)
}

/// A client-verified unencrypted LWW history for one physical document.
///
/// The caller supplies canonical block bytes and its observed composite heads.
/// This checks CID integrity, complete ancestry to the DocID's genesis and
/// field-head derivation. A server withholding a newer head cannot cause a
/// different graph to be signed: the later signing wave must match this one.
pub struct ClientUpdateSnapshot {
    pub(super) doc_id: String,
    pub(super) versions: RapidHashSet<String>,
    pub(super) heads: RapidHashMap<String, Vec<Cid>>,
    pub(super) priorities: RapidHashMap<String, u64>,
    // Only the schema-aware signing step can break equal-priority ties.
    pub(super) values: RapidHashMap<String, Vec<Vec<u8>>>,
    pub(super) max_priority: u64,
    pub(super) immutable_fields: RapidHashSet<String>,
}

impl ClientUpdateSnapshot {
    /// Verify every supplied block and derive live field heads from the
    /// composite history rooted in `doc_id`.
    pub fn from_blocks(
        doc_id: &str,
        blocks: &[Vec<u8>],
        composite_heads: &[Cid],
    ) -> crate::Result<Self> {
        Self::from_blocks_checked(doc_id, blocks, composite_heads).map_err(crate::Error::from)
    }
}
impl ClientUpdateSnapshot {
    pub(crate) fn from_blocks_checked(
        doc_id: &str,
        blocks: &[Vec<u8>],
        composite_heads: &[Cid],
    ) -> Result<Self, ClientUpdateError> {
        DocID::from_string(doc_id).map_err(|_| ClientUpdateError::InvalidSnapshot)?;
        if composite_heads.is_empty()
            || composite_heads.iter().collect::<RapidHashSet<_>>().len() != composite_heads.len()
        {
            return Err(ClientUpdateError::InvalidSnapshot);
        }
        let mut by_cid = RapidHashMap::new();
        let mut signatures = RapidHashMap::new();
        for bytes in blocks {
            let cid =
                generate_cid_from_bytes(bytes).map_err(|_| ClientUpdateError::InvalidSnapshot)?;
            if let Ok(block) = Block::from_dag_cbor(bytes) {
                if block
                    .to_dag_cbor()
                    .map_err(|_| ClientUpdateError::InvalidSnapshot)?
                    != *bytes
                    || block.encryption.is_some()
                    || by_cid.insert(cid, block).is_some()
                {
                    return Err(ClientUpdateError::InvalidSnapshot);
                }
            } else {
                let signature = Signature::from_dag_cbor(bytes)
                    .map_err(|_| ClientUpdateError::InvalidSnapshot)?;
                if signature
                    .to_dag_cbor()
                    .map_err(|_| ClientUpdateError::InvalidSnapshot)?
                    != *bytes
                    || signatures.insert(cid, signature).is_some()
                {
                    return Err(ClientUpdateError::InvalidSnapshot);
                }
            }
        }
        let mut versions = RapidHashSet::new();
        let mut visited = RapidHashSet::new();
        let mut fields = Vec::new();
        let mut pending = composite_heads.to_vec();
        let mut found_genesis = false;
        let mut immutable = RapidHashMap::new();
        while let Some(cid) = pending.pop() {
            if !visited.insert(cid) {
                continue;
            }
            let block = by_cid.get(&cid).ok_or(ClientUpdateError::InvalidSnapshot)?;
            let CrdtDelta::Composite(delta) = &block.delta else {
                return Err(ClientUpdateError::InvalidSnapshot);
            };
            if delta.status != 1 {
                return Err(ClientUpdateError::InvalidSnapshot);
            }
            versions.insert(delta.collection_version_id.clone());
            let parents = block.heads.as_deref().unwrap_or_default();
            if parents.is_empty() {
                if genesis_doc_id(&cid, block, &by_cid) != doc_id {
                    return Err(ClientUpdateError::InvalidSnapshot);
                }
                found_genesis = true;
            } else {
                for parent in parents {
                    let previous = by_cid
                        .get(parent)
                        .ok_or(ClientUpdateError::InvalidSnapshot)?;
                    if !matches!(&previous.delta, CrdtDelta::Composite(value) if value.priority < delta.priority)
                    {
                        return Err(ClientUpdateError::InvalidSnapshot);
                    }
                    pending.push(*parent);
                }
            }
            for link in block.links.as_deref().unwrap_or_default() {
                if link.name == IMMUTABLE_LINK_NAME {
                    if !parents.is_empty() || genesis_doc_id(&cid, block, &by_cid) != doc_id {
                        return Err(ClientUpdateError::InvalidSnapshot);
                    }
                    let signed = by_cid
                        .get(&link.link)
                        .ok_or(ClientUpdateError::InvalidSnapshot)?;
                    let CrdtDelta::Immutable(delta) = &signed.delta else {
                        return Err(ClientUpdateError::InvalidSnapshot);
                    };
                    if delta.priority != 1 || signed.heads.is_some() || signed.links.is_some() {
                        return Err(ClientUpdateError::InvalidSnapshot);
                    }
                    let signature = signed
                        .signature
                        .and_then(|cid| signatures.get(&cid))
                        .ok_or(ClientUpdateError::InvalidSnapshot)?;
                    crate::block::verify::verified_signature_signer_did(signed, signature)
                        .map_err(|_| ClientUpdateError::InvalidSnapshot)?;
                    versions.insert(delta.collection_version_id.clone());
                    for name in delta.fields.keys() {
                        if immutable.insert(name.clone(), link.link).is_some() {
                            return Err(ClientUpdateError::InvalidSnapshot);
                        }
                    }
                } else {
                    fields.push((link.name.clone(), link.link));
                }
            }
        }
        if !found_genesis {
            return Err(ClientUpdateError::InvalidSnapshot);
        }
        let mut field_blocks = RapidHashMap::new();
        let mut superseded = RapidHashSet::new();
        while let Some((name, cid)) = fields.pop() {
            if let Some(existing) = field_blocks.get(&cid) {
                if existing != &name {
                    return Err(ClientUpdateError::InvalidSnapshot);
                }
                continue;
            }
            if immutable.contains_key(&name) {
                return Err(ClientUpdateError::InvalidSnapshot);
            }
            let block = by_cid.get(&cid).ok_or(ClientUpdateError::InvalidSnapshot)?;
            let CrdtDelta::Lww(delta) = &block.delta else {
                return Err(ClientUpdateError::InvalidSnapshot);
            };
            if delta.field_name != name || block.links.is_some() {
                return Err(ClientUpdateError::InvalidSnapshot);
            }
            versions.insert(delta.collection_version_id.clone());
            for parent in block.heads.as_deref().unwrap_or_default() {
                let previous = by_cid
                    .get(parent)
                    .ok_or(ClientUpdateError::InvalidSnapshot)?;
                if !matches!(&previous.delta, CrdtDelta::Lww(value) if value.field_name == name && value.priority < delta.priority)
                {
                    return Err(ClientUpdateError::InvalidSnapshot);
                }
                superseded.insert(*parent);
                fields.push((name.clone(), *parent));
            }
            field_blocks.insert(cid, name);
        }
        let mut heads = RapidHashMap::new();
        let mut priorities = RapidHashMap::new();
        let mut max_priority = 0;
        let mut values: RapidHashMap<String, Vec<Vec<u8>>> = RapidHashMap::new();
        for (cid, name) in field_blocks {
            if superseded.contains(&cid) {
                continue;
            }
            let CrdtDelta::Lww(delta) = &mut by_cid
                .get_mut(&cid)
                .ok_or(ClientUpdateError::InvalidSnapshot)?
                .delta
            else {
                return Err(ClientUpdateError::InvalidSnapshot);
            };
            let priority = delta.priority;
            heads.entry(name.clone()).or_insert_with(Vec::new).push(cid);
            let current = priorities.entry(name.clone()).or_insert(0);
            if priority >= *current {
                let candidates = values.entry(name).or_default();
                if priority > *current {
                    candidates.clear();
                    *current = priority;
                }
                candidates.push(std::mem::take(&mut delta.data));
            }
            max_priority = max_priority.max(priority);
        }
        let immutable_fields = immutable.keys().cloned().collect();
        for (name, cid) in immutable {
            heads.insert(name.clone(), vec![cid]);
            priorities.insert(name, 1);
            max_priority = max_priority.max(1);
        }
        for cid in composite_heads {
            let block = by_cid.get(cid).ok_or(ClientUpdateError::InvalidSnapshot)?;
            let priority = block.delta.priority();
            max_priority = max_priority.max(priority);
            let current = priorities.entry("C".to_owned()).or_insert(0);
            *current = (*current).max(priority);
        }
        heads.insert("C".to_owned(), composite_heads.to_vec());
        Ok(Self {
            doc_id: doc_id.to_owned(),
            versions,
            heads,
            priorities,
            values,
            max_priority,
            immutable_fields,
        })
    }
}
