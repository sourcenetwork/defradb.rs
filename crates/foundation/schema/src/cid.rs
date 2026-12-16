//! CID (Content Identifier) generation for schema definitions.
//!
//! This module generates CIDs compatible with Go DefraDB's IPLD block format.
//! Uses defra-core's Block type with serde_ipld_dagcbor for proper DAG-CBOR encoding.

use cid::Cid;
use defra_core::{
    Block, ChunkedFieldDelta, CollectionDefinitionDeltaPayload, CollectionSetDeltaPayload,
    CrdtDelta, DAGLink, FieldDefinitionDeltaPayload, VectorEmbeddingDelta,
    VectorIndexDimensionsDelta, DAG_CBOR_CODEC, SHA2_256_CODE,
};
use multihash::Multihash;
use sha2::{Digest, Sha256};

use crate::{FieldDescription, FieldKind};

/// Block with its CID and serialized DAG-CBOR bytes.
///
/// Used when blocks need to be stored in the blockstore, not just have their CID computed.
#[derive(Debug, Clone)]
pub struct BlockWithCid {
    /// The content identifier for this block.
    pub cid: Cid,
    /// The DAG-CBOR serialized bytes of the block.
    pub bytes: Vec<u8>,
}

/// What a collection's identity commits to beyond the shape of its data.
///
/// These are promises to writers rather than choices a node makes for itself,
/// so they belong in the identity: a collection under a different root, or one
/// whose history is verifiable when another's is not, is a different
/// collection.
///
/// A schema opts into carrying them by declaring a governance root, or a
/// policy: a collection with a policy commits to its owner and policy, and
/// its fields to their `@immutable` and `@policy(relation:)`
/// ([`Self::binds_fields`]). Without either, nothing here but the `@chunk`
/// settings reaches the delta, and every identity is byte-identical to what
/// it was before any of this existed, whatever `@immutable` or `@branchable`
/// the schema carries. The gate is in the schema because identity is
/// derived from the schema: an opt-in that lived in node configuration would
/// let two nodes running the same schema disagree about what a collection is,
/// which is the failure the commitment exists to rule out.
#[derive(Debug, Clone, Copy, Default)]
pub struct Commitments<'a> {
    /// The governance root claiming the collection, from `@governed`.
    pub governance_root: Option<&'a str>,
    /// Whether the collection's history is one verifiable entity.
    pub is_branchable: bool,
    /// The collection's policy, as a CID over its reference.
    ///
    /// **Version ID only.** The collection ID derivation leaves this unset, so
    /// attaching or amending a policy mints a new version without changing
    /// which collection it is. Like the rest, it reaches the delta only for a
    /// governed collection.
    pub policy_cid: Option<Cid>,
    /// The owner, policy, resource and nonce of a collection with a policy
    /// ([`policy_identity_commitment`]). Unlike the rest it reaches the delta
    /// governed or not, and with it the version's `policy_cid`: a collection
    /// with a policy is bound to its owner and policy.
    pub policy_identity: Option<Cid>,
    /// The policy reference itself, carried in the clear beside
    /// `policy_identity`: without its revision in the collection ID's delta,
    /// with it in a version's, where `policy_cid` is set.
    pub policy: Option<&'a crate::PolicyDescription>,
    /// The `@chunk` settings. They reach the delta governed or not, because
    /// they decide how every node cuts the text.
    pub chunked_fields: &'a [crate::ChunkedField],
    /// The parent field of a generated chunk collection.
    pub chunk_of: Option<&'a crate::ChunkSource>,
    /// Deterministic generation token for a switched chunk collection version.
    pub embedding_generation: Option<&'a str>,
    /// Replacement vector embeddings carried by a switched chunk collection version.
    pub vector_embeddings: &'a [crate::VectorEmbeddingDescription],
    /// Replacement indexes whose vector dimensions are carried by a switched chunk version.
    pub indexes: &'a [crate::IndexDescription],
}

/// Deterministic generation identifier for a switched chunk collection version.
///
/// Two nodes making the same embedding switch from the same previous version
/// compute the same generation token, the same definition block CID, and the
/// same generation-scoped chunk DocIDs.
pub fn embedding_generation_id(
    previous_version_id: &str,
    embeddings: &[crate::VectorEmbeddingDescription],
    indexes: &[crate::IndexDescription],
) -> crate::Result<String> {
    let mut embedding_deltas: Vec<VectorEmbeddingDelta> =
        embeddings.iter().map(VectorEmbeddingDelta::from).collect();
    embedding_deltas.sort_by(|a, b| a.field_name.cmp(&b.field_name));

    let mut index_deltas: Vec<VectorIndexDimensionsDelta> = indexes
        .iter()
        .filter_map(|index| {
            index.vector().map(|vector| VectorIndexDimensionsDelta {
                name: index.name.clone(),
                dimensions: vector.dimensions,
            })
        })
        .collect();
    index_deltas.sort_by(|a, b| a.name.cmp(&b.name));

    let bytes =
        serde_ipld_dagcbor::to_vec(&(previous_version_id, &embedding_deltas, &index_deltas))
            .map_err(|error| crate::SchemaError::CidGeneration(error.to_string()))?;
    Ok(generate_cid_from_bytes(&bytes)?.to_string())
}

/// The policy commitment for a collection's optional policy.
///
/// `None` when there is no policy, and also when its CID cannot be generated:
/// a policy that will not hash leaves the version where it was rather than
/// failing the write.
pub fn policy_commitment(policy: Option<&crate::PolicyDescription>) -> Option<Cid> {
    policy.and_then(|policy| generate_policy_cid(policy).ok())
}

/// What the identity of a collection with a policy commits to: its owner,
/// policy, resource and nonce. `None` for a policy with no owner, which only a
/// record from before collections were bound to their owner has.
pub fn policy_identity_commitment(policy: Option<&crate::PolicyDescription>) -> Option<Cid> {
    let policy = policy.filter(|policy| policy.owner.is_some())?;
    generate_policy_cid(&policy.identity()).ok()
}

/// The policy reference `policy` as a delta carries it, with its revision
/// when the delta is a version's.
pub fn policy_reference(
    policy: &crate::PolicyDescription,
    with_revision: bool,
) -> defra_core::block::PolicyReferenceDelta {
    defra_core::block::PolicyReferenceDelta {
        id: policy.id.clone(),
        resource: policy.resource_name.clone(),
        owner: policy.owner.clone().unwrap_or_default(),
        nonce: policy.nonce.clone(),
        revision: policy.revision.clone().filter(|_| with_revision),
    }
}

/// The policy reference a delta carries, as a collection's policy.
pub fn policy_of_reference(
    reference: &defra_core::block::PolicyReferenceDelta,
) -> crate::PolicyDescription {
    let mut policy = crate::PolicyDescription::new(&reference.id, &reference.resource);
    policy.owner = Some(reference.owner.clone());
    policy.nonce.clone_from(&reference.nonce);
    policy.revision.clone_from(&reference.revision);
    policy
}

/// A CID over a policy reference, for the version ID.
///
/// It commits to the reference — the policy's ID and resource name — and not
/// to the policy's text, which lives wherever ACP keeps it. Amending a policy
/// there therefore changes the rules without changing this CID.
pub fn generate_policy_cid(policy: &crate::PolicyDescription) -> crate::Result<Cid> {
    let bytes = serde_ipld_dagcbor::to_vec(policy)
        .map_err(|error| crate::SchemaError::CidGeneration(error.to_string()))?;
    let digest = Sha256::digest(&bytes);
    let multihash = Multihash::wrap(SHA2_256_CODE, &digest)
        .map_err(|error| crate::SchemaError::CidGeneration(error.to_string()))?;
    Ok(Cid::new_v1(DAG_CBOR_CODEC, multihash))
}

impl<'a> Commitments<'a> {
    /// The commitments a collection version declares.
    pub fn of(version: &'a crate::CollectionVersion) -> Self {
        let switched = version.is_generated() && version.embedding_generation.is_some();
        Self {
            governance_root: version.governance_root.as_deref(),
            is_branchable: version.is_branchable,
            policy_cid: policy_commitment(version.policy.as_ref()),
            policy_identity: policy_identity_commitment(version.policy.as_ref()),
            policy: version.policy.as_ref(),
            chunked_fields: &version.chunked_fields,
            chunk_of: version.chunk_of.as_ref(),
            embedding_generation: switched
                .then_some(version.embedding_generation.as_deref())
                .flatten(),
            vector_embeddings: if switched {
                &version.vector_embeddings
            } else {
                &[]
            },
            indexes: if switched { &version.indexes } else { &[] },
        }
    }

    /// Whether the schema declared a root, and so opted its identity into
    /// committing to the rest of these.
    pub fn is_governed(&self) -> bool {
        self.governance_root.is_some()
    }

    /// Whether the fields' `@immutable` and `@policy(relation:)` enter their
    /// identity: in a governed collection, and in one bound to its owner and
    /// policy, so a replica derives the same IDs and keeps the bindings its
    /// creates are judged through.
    pub fn binds_fields(&self) -> bool {
        self.is_governed() || self.policy_identity.is_some()
    }
}

/// Generates a CID for a field definition with priority=1.
///
/// This matches Go's field definition block structure using defra-core's Block type.
/// For collections with multiple fields, use `generate_field_cid_with_priority` instead
/// to match Go's behavior of incrementing priorities (1, 2, 3, ...).
pub fn generate_field_cid(field: &FieldDescription) -> crate::Result<Cid> {
    generate_field_cid_with_priority(field, 1, false)
}

/// Generates a CID for a field definition with a specific priority.
///
/// Go assigns incrementing priorities to each field block (1 for first, 2 for second, etc).
/// The priority affects the CID, so it must match Go's assignment order.
pub fn generate_field_cid_with_priority(
    field: &FieldDescription,
    priority: u64,
    binds_fields: bool,
) -> crate::Result<Cid> {
    generate_field_cid_with_priority_and_heads(field, priority, &[], binds_fields)
}

/// Generates a CID for a field definition with priority and heads.
///
/// During schema patching, existing fields get new blocks with their old CID as a head,
/// matching Go's `AddDelta` behavior where each field's headstore provides previous CIDs.
pub fn generate_field_cid_with_priority_and_heads(
    field: &FieldDescription,
    priority: u64,
    heads: &[Cid],
    binds_fields: bool,
) -> crate::Result<Cid> {
    let delta = field_to_delta_with_priority(field, priority, binds_fields)?;
    let block = Block::new(CrdtDelta::FieldDefinition(delta), heads.to_vec(), vec![]);
    generate_block_cid(&block)
}

/// Generates a CID for a collection definition with priority = num_fields + 1.
///
/// This matches Go's collection definition block structure using defra-core's Block type.
/// Field CIDs are included as DAGLinks (matching Go's behavior where collection blocks
/// link to their field definition blocks).
///
/// NOTE: This calculates priority as (num_fields + 1). For Go AddCollection compatibility,
/// use `generate_collection_cid_with_priority` with priority=1 instead.
pub fn generate_collection_cid(name: &str, field_cids: &[Cid]) -> crate::Result<Cid> {
    // Priority = num_fields + 1 (legacy behavior)
    let priority = (field_cids.len() as u64) + 1;
    generate_collection_cid_with_priority(name, field_cids, priority)
}

/// Generates a CID for a collection definition with a specific priority.
///
/// This matches Go's collection definition block structure using defra-core's Block type.
/// Field CIDs are included as DAGLinks (matching Go's behavior where collection blocks
/// link to their field definition blocks).
///
/// IMPORTANT: Go's actual AddCollection uses priority=1 for ALL blocks (both field and collection),
/// not incrementing priorities. Use priority=1 for Go interoperability.
pub fn generate_collection_cid_with_priority(
    name: &str,
    field_cids: &[Cid],
    priority: u64,
) -> crate::Result<Cid> {
    generate_collection_cid_with_priority_and_heads(name, field_cids, priority, &[])
}

/// Generate a collection CID with specific priority and head CIDs.
///
/// The `name` parameter is optional: Go's Delta only includes the name when it changed.
/// For initial creation, pass `Some(name)`. For patches that only add fields, pass `None`.
pub fn generate_collection_cid_with_priority_and_heads(
    name: &str,
    field_cids: &[Cid],
    priority: u64,
    heads: &[Cid],
) -> crate::Result<Cid> {
    generate_collection_cid_governed(name, field_cids, priority, heads, Commitments::default())
}

/// Generate a collection CID, hashing in the governance root when there is one.
///
/// `None` builds exactly the delta this function built before governance
/// existed, so an ungoverned collection keeps its CID byte for byte. A root
/// changes the delta and so the identity: the same schema under two roots is
/// two collections, and a node that does not know the root is not a replica
/// of either.
pub fn generate_collection_cid_governed(
    name: &str,
    field_cids: &[Cid],
    priority: u64,
    heads: &[Cid],
    commitments: Commitments<'_>,
) -> crate::Result<Cid> {
    generate_collection_cid_full_with_query(
        Some(name),
        field_cids,
        priority,
        heads,
        None,
        None,
        commitments,
    )
}

/// Generate a collection CID with optional name, priority, and head CIDs.
///
/// Go's CollectionDefinition.Delta() only sets Name when it differs from the old version.
/// For patches that only add fields (name unchanged), pass `name=None` to match Go.
pub fn generate_collection_cid_full(
    name: Option<&str>,
    field_cids: &[Cid],
    priority: u64,
    heads: &[Cid],
) -> crate::Result<Cid> {
    generate_collection_cid_full_with_query(
        name,
        field_cids,
        priority,
        heads,
        None,
        None,
        Commitments::default(),
    )
}

/// Generate a collection CID with optional name, priority, head CIDs, and query data.
///
/// For view collections, `query_select` contains the JSON-encoded query definition
/// and `query_transform` contains the lens transform CID.
#[allow(clippy::too_many_arguments)]
pub fn generate_collection_cid_full_with_query(
    name: Option<&str>,
    field_cids: &[Cid],
    priority: u64,
    heads: &[Cid],
    query_select: Option<&[u8]>,
    query_transform: Option<&Cid>,
    commitments: Commitments<'_>,
) -> crate::Result<Cid> {
    let delta = build_collection_delta(name, priority, query_select, query_transform, commitments);

    let links: Vec<DAGLink> = field_cids
        .iter()
        .map(|cid| DAGLink::new("", *cid))
        .collect();

    let block = Block::new(
        CrdtDelta::CollectionDefinition(Box::new(delta)),
        heads.to_vec(),
        links,
    );
    generate_block_cid(&block)
}

/// Helper to build a CollectionDefinitionDeltaPayload with optional fields.
/// Build the delta a collection's identity is a CID over.
///
/// The commitments enter only when the schema declared a governance root:
/// without one the bytes are exactly what they were before governance
/// existed, so no collection anyone has today changes identity.
fn build_collection_delta(
    name: Option<&str>,
    priority: u64,
    query_select: Option<&[u8]>,
    query_transform: Option<&Cid>,
    commitments: Commitments<'_>,
) -> CollectionDefinitionDeltaPayload {
    let mut delta = CollectionDefinitionDeltaPayload::new(priority);
    if let Some(n) = name {
        delta = delta.with_name(n);
    }
    if let Some(qs) = query_select {
        delta = delta.with_query_select(qs.to_vec());
    }
    if let Some(qt) = query_transform {
        delta = delta.with_query_transform(*qt);
    }
    if let Some(root) = commitments.governance_root {
        delta = delta.with_governance_root(root);
        delta = delta.with_branchable(commitments.is_branchable);
        if let Some(policy) = commitments.policy_cid {
            delta = delta.with_policy_cid(policy);
        }
    }
    if let Some(identity) = commitments.policy_identity {
        delta = delta.with_policy_identity(identity);
        if let Some(policy) = commitments.policy_cid {
            delta = delta.with_policy_cid(policy);
        }
        if let Some(policy) = commitments.policy {
            delta = delta
                .with_policy_reference(policy_reference(policy, commitments.policy_cid.is_some()));
        }
    }
    // Sorted, so the order fields appear in the SDL doesn't change the identity.
    let mut chunked: Vec<ChunkedFieldDelta> = commitments
        .chunked_fields
        .iter()
        .map(ChunkedFieldDelta::from)
        .collect();
    chunked.sort_by(|a, b| a.field.cmp(&b.field));
    delta = delta.with_chunked_fields(chunked);
    if let Some(source) = commitments.chunk_of {
        delta = delta.with_chunk_of(source.into());
    }
    if let Some(generation) = commitments.embedding_generation {
        delta = delta.with_embedding_generation(generation);
        let mut embeddings: Vec<VectorEmbeddingDelta> = commitments
            .vector_embeddings
            .iter()
            .map(VectorEmbeddingDelta::from)
            .collect();
        embeddings.sort_by(|a, b| a.field_name.cmp(&b.field_name));
        delta = delta.with_vector_embeddings(embeddings);

        let mut index_dims: Vec<VectorIndexDimensionsDelta> = commitments
            .indexes
            .iter()
            .filter_map(|index| {
                index.vector().map(|vector| VectorIndexDimensionsDelta {
                    name: index.name.clone(),
                    dimensions: vector.dimensions,
                })
            })
            .collect();
        index_dims.sort_by(|a, b| a.name.cmp(&b.name));
        delta = delta.with_vector_index_dimensions(index_dims);
    }
    delta
}

/// Generates a CID from a Block using DAG-CBOR encoding.
fn generate_block_cid(block: &Block) -> crate::Result<Cid> {
    let (cid, _bytes) = generate_block_cid_and_bytes(block)?;
    Ok(cid)
}

/// Generates a CID and serialized bytes from a Block using DAG-CBOR encoding.
fn generate_block_cid_and_bytes(block: &Block) -> crate::Result<(Cid, Vec<u8>)> {
    // Serialize to DAG-CBOR using serde_ipld_dagcbor
    let cbor_bytes = block
        .to_dag_cbor()
        .map_err(|e| crate::SchemaError::CidGeneration(e.to_string()))?;

    let cid = generate_cid_from_bytes(&cbor_bytes)?;
    Ok((cid, cbor_bytes))
}

/// Generates a CID from already-serialized DAG-CBOR bytes.
fn generate_cid_from_bytes(cbor_bytes: &[u8]) -> crate::Result<Cid> {
    // Hash with SHA2-256
    let mut hasher = Sha256::new();
    hasher.update(cbor_bytes);
    let hash_bytes = hasher.finalize();

    // Create multihash (CID crate uses Multihash<64>)
    let mh: Multihash<64> = Multihash::wrap(SHA2_256_CODE, &hash_bytes)
        .map_err(|e| crate::SchemaError::CidGeneration(e.to_string()))?;

    // Create CIDv1 with DAG-CBOR codec
    Ok(Cid::new_v1(DAG_CBOR_CODEC, mh))
}

/// Generate a field definition block with CID and bytes for storage.
///
/// Unlike `generate_field_cid_with_priority_and_heads`, this returns the serialized block
/// bytes so they can be stored in the blockstore for block sync.
pub fn generate_field_block_with_priority_and_heads(
    field: &FieldDescription,
    priority: u64,
    heads: &[Cid],
    binds_fields: bool,
) -> crate::Result<BlockWithCid> {
    let delta = field_to_delta_with_priority(field, priority, binds_fields)?;
    let block = Block::new(CrdtDelta::FieldDefinition(delta), heads.to_vec(), vec![]);
    let (cid, bytes) = generate_block_cid_and_bytes(&block)?;
    Ok(BlockWithCid { cid, bytes })
}

/// Generate a collection definition block with CID and bytes for storage.
///
/// Unlike `generate_collection_cid_full`, this returns the serialized block bytes
/// so they can be stored in the blockstore for block sync.
pub fn generate_collection_block_full(
    name: Option<&str>,
    field_cids: &[Cid],
    priority: u64,
    heads: &[Cid],
) -> crate::Result<BlockWithCid> {
    generate_collection_block_full_with_query(
        name,
        field_cids,
        priority,
        heads,
        None,
        None,
        Commitments::default(),
    )
}

/// Generate a collection definition block (CID + bytes) with optional query data.
///
/// For view collections, includes `query_select` and `query_transform` in the delta
/// so peers can identify the collection as a view after block sync.
#[allow(clippy::too_many_arguments)]
pub fn generate_collection_block_full_with_query(
    name: Option<&str>,
    field_cids: &[Cid],
    priority: u64,
    heads: &[Cid],
    query_select: Option<&[u8]>,
    query_transform: Option<&Cid>,
    commitments: Commitments<'_>,
) -> crate::Result<BlockWithCid> {
    let delta = build_collection_delta(name, priority, query_select, query_transform, commitments);

    let links: Vec<DAGLink> = field_cids
        .iter()
        .map(|cid| DAGLink::new("", *cid))
        .collect();

    let block = Block::new(
        CrdtDelta::CollectionDefinition(Box::new(delta)),
        heads.to_vec(),
        links,
    );
    let (cid, bytes) = generate_block_cid_and_bytes(&block)?;
    Ok(BlockWithCid { cid, bytes })
}

/// Generates a CollectionSetID CID from the collection CIDs of a circular relation group.
///
/// Matches Go's `saveBlocks()` in `internal/db/collection_id.go`:
/// - Creates a `CollectionSetDelta { priority: 1 }`
/// - Links each collection CID as a DAGLink with empty name
/// - Block::new() sorts links by CID string
/// - DAG-CBOR encode → SHA2-256 → CIDv1
pub fn generate_collection_set_cid(collection_cids: &[Cid]) -> crate::Result<Cid> {
    let delta = CollectionSetDeltaPayload::new(1);
    let links: Vec<DAGLink> = collection_cids
        .iter()
        .map(|cid| DAGLink::new("", *cid))
        .collect();
    let block = Block::new(CrdtDelta::CollectionSet(delta), vec![], links);
    generate_block_cid(&block)
}

/// Convert a FieldDescription to a FieldDefinitionDeltaPayload with a specific
/// priority. `binds_fields` ([`Commitments::binds_fields`]) brings the field's
/// `@immutable` and `@policy(relation:)` into it.
fn field_to_delta_with_priority(
    field: &FieldDescription,
    priority: u64,
    binds_fields: bool,
) -> crate::Result<FieldDefinitionDeltaPayload> {
    let mut delta = FieldDefinitionDeltaPayload::new(priority)
        .with_name(&field.name)
        .with_crdt(field.crdt_type.to_u8())
        .with_immutable(binds_fields && field.immutable)
        .with_policy_relation(field.policy_relation.clone().filter(|_| binds_fields));
    if let Some(name) = field.crdt_type.custom_name() {
        delta = delta.with_custom_crdt(name.as_str());
    }

    match &field.kind {
        FieldKind::Scalar(k) => {
            delta = delta.with_scalar_kind(*k as u8);
        }
        FieldKind::ScalarArray(k) => {
            delta = delta.with_scalar_kind(*k as u8);
        }
        FieldKind::Relation { collection_id, .. } => {
            delta = delta.with_collection_id(collection_id);
        }
        FieldKind::SelfRef { relative_id, .. } => {
            if !relative_id.is_empty() {
                let rel_id = relative_id.parse::<i32>().map_err(|e| {
                    crate::SchemaError::CidGeneration(format!(
                        "Invalid relative_id '{}': {}",
                        relative_id, e
                    ))
                })?;
                delta = delta.with_relative_id(rel_id);
            }
        }
        FieldKind::Named { .. } => {}
    }

    Ok(delta)
}
