//! Conversions from DefraDB types to IPLD.

use std::collections::BTreeMap;

use ipld_core::ipld::Ipld;

use crate::block::{
    is_default_cutter, is_default_splitter_version, Block, ChunkOfDelta, ChunkedFieldDelta,
    CollectionDefinitionDeltaPayload, CollectionDeltaPayload, CompositeDeltaPayload,
    CounterDeltaPayload, CrdtDelta, CustomDeltaPayload, DAGLink, Encryption,
    FieldDefinitionDeltaPayload, ImmutableDeltaPayload, JsonDeltaPayload, LwwDeltaPayload,
    PieceSettingsDelta, SetDeltaPayload, Signature, SignatureHeader, SignatureType,
    TextDeltaPayload, VectorEmbeddingDelta, VectorIndexDimensionsDelta,
};
use crate::{Error, Result};

impl TryFrom<&Block> for Ipld {
    type Error = Error;

    fn try_from(block: &Block) -> Result<Self> {
        let mut map = BTreeMap::new();

        map.insert("delta".to_string(), Ipld::try_from(&block.delta)?);

        if let Some(ref heads) = block.heads {
            let mut heads_ipld = Vec::with_capacity(heads.len());
            for cid in heads {
                heads_ipld.push(Ipld::Link(*cid));
            }
            map.insert("heads".to_string(), Ipld::List(heads_ipld));
        }

        if let Some(ref links) = block.links {
            let mut links_ipld = Vec::with_capacity(links.len());
            for link in links {
                links_ipld.push(Ipld::try_from(link)?);
            }
            map.insert("links".to_string(), Ipld::List(links_ipld));
        }

        if let Some(ref enc) = block.encryption {
            map.insert("encryption".to_string(), Ipld::Link(*enc));
        }

        if let Some(ref sig) = block.signature {
            map.insert("signature".to_string(), Ipld::Link(*sig));
        }

        if block.no_owner {
            map.insert("noOwner".to_string(), Ipld::Bool(true));
        }

        Ok(Ipld::Map(map))
    }
}

impl TryFrom<Block> for Ipld {
    type Error = Error;

    fn try_from(block: Block) -> Result<Self> {
        Ipld::try_from(&block)
    }
}

impl TryFrom<&DAGLink> for Ipld {
    type Error = Error;

    fn try_from(link: &DAGLink) -> Result<Self> {
        let mut map = BTreeMap::new();
        map.insert("name".to_string(), Ipld::String(link.name.clone()));
        map.insert("link".to_string(), Ipld::Link(link.link));
        Ok(Ipld::Map(map))
    }
}

impl TryFrom<&CrdtDelta> for Ipld {
    type Error = Error;

    fn try_from(delta: &CrdtDelta) -> Result<Self> {
        let mut map = BTreeMap::new();
        match delta {
            CrdtDelta::Lww(payload) => {
                map.insert("lww".to_string(), Ipld::from(payload));
            }
            CrdtDelta::Counter(payload) => {
                map.insert("counter".to_string(), Ipld::from(payload));
            }
            CrdtDelta::Composite(payload) => {
                map.insert("composite".to_string(), Ipld::from(payload));
            }
            CrdtDelta::Immutable(payload) => {
                map.insert("immutable".to_string(), Ipld::from(payload));
            }
            CrdtDelta::Text(payload) => {
                map.insert("text".to_string(), Ipld::from(payload));
            }
            CrdtDelta::Json(payload) => {
                map.insert("json".to_string(), Ipld::from(payload));
            }
            CrdtDelta::Set(payload) => {
                map.insert("set".to_string(), Ipld::from(payload));
            }
            CrdtDelta::Custom(payload) => {
                map.insert("custom".to_string(), Ipld::from(payload));
            }
            CrdtDelta::Collection(payload) => {
                map.insert("collection".to_string(), Ipld::from(payload));
            }
            CrdtDelta::CollectionSet(payload) => {
                let mut inner = BTreeMap::new();
                inner.insert(
                    "priority".to_string(),
                    Ipld::Integer(payload.priority as i128),
                );
                map.insert("collectionSet".to_string(), Ipld::Map(inner));
            }
            CrdtDelta::FieldDefinition(payload) => {
                map.insert("fieldDefinition".to_string(), Ipld::from(payload));
            }
            CrdtDelta::CollectionDefinition(payload) => {
                map.insert(
                    "collectionDefinition".to_string(),
                    Ipld::try_from(payload.as_ref())?,
                );
            }
        }
        Ok(Ipld::Map(map))
    }
}

// Most payload types don't contain CIDs, so they can use infallible From.
// CollectionDefinitionDeltaPayload is an exception (has query_transform CID).

impl From<&LwwDeltaPayload> for Ipld {
    fn from(payload: &LwwDeltaPayload) -> Self {
        let mut map = BTreeMap::new();
        map.insert(
            "fieldName".to_string(),
            Ipld::String(payload.field_name.clone()),
        );
        map.insert(
            "priority".to_string(),
            Ipld::Integer(payload.priority as i128),
        );
        map.insert(
            "schemaVersionID".to_string(),
            Ipld::String(payload.collection_version_id.clone()),
        );
        map.insert("data".to_string(), Ipld::Bytes(payload.data.clone()));
        Ipld::Map(map)
    }
}

impl From<&CustomDeltaPayload> for Ipld {
    fn from(payload: &CustomDeltaPayload) -> Self {
        let mut map = BTreeMap::new();
        map.insert("crdt".to_string(), Ipld::String(payload.crdt.clone()));
        map.insert(
            "fieldName".to_string(),
            Ipld::String(payload.field_name.clone()),
        );
        map.insert(
            "priority".to_string(),
            Ipld::Integer(payload.priority as i128),
        );
        if let Some(nonce) = payload.nonce {
            map.insert("nonce".to_string(), Ipld::Integer(nonce as i128));
        }
        map.insert(
            "schemaVersionID".to_string(),
            Ipld::String(payload.collection_version_id.clone()),
        );
        map.insert("data".to_string(), Ipld::Bytes(payload.data.clone()));
        Ipld::Map(map)
    }
}

impl From<&TextDeltaPayload> for Ipld {
    fn from(payload: &TextDeltaPayload) -> Self {
        let mut map = BTreeMap::new();
        map.insert(
            "fieldName".to_string(),
            Ipld::String(payload.field_name.clone()),
        );
        map.insert(
            "priority".to_string(),
            Ipld::Integer(payload.priority as i128),
        );
        map.insert(
            "schemaVersionID".to_string(),
            Ipld::String(payload.collection_version_id.clone()),
        );
        map.insert("data".to_string(), Ipld::Bytes(payload.data.clone()));
        Ipld::Map(map)
    }
}

impl From<&JsonDeltaPayload> for Ipld {
    fn from(payload: &JsonDeltaPayload) -> Self {
        let mut map = BTreeMap::new();
        map.insert(
            "fieldName".to_string(),
            Ipld::String(payload.field_name.clone()),
        );
        map.insert(
            "priority".to_string(),
            Ipld::Integer(payload.priority as i128),
        );
        map.insert(
            "schemaVersionID".to_string(),
            Ipld::String(payload.collection_version_id.clone()),
        );
        map.insert("data".to_string(), Ipld::Bytes(payload.data.clone()));
        Ipld::Map(map)
    }
}

impl From<&SetDeltaPayload> for Ipld {
    fn from(payload: &SetDeltaPayload) -> Self {
        let mut map = BTreeMap::new();
        map.insert(
            "fieldName".to_string(),
            Ipld::String(payload.field_name.clone()),
        );
        map.insert(
            "priority".to_string(),
            Ipld::Integer(payload.priority as i128),
        );
        map.insert(
            "schemaVersionID".to_string(),
            Ipld::String(payload.collection_version_id.clone()),
        );
        map.insert("data".to_string(), Ipld::Bytes(payload.data.clone()));
        Ipld::Map(map)
    }
}

impl From<&ImmutableDeltaPayload> for Ipld {
    fn from(payload: &ImmutableDeltaPayload) -> Self {
        let fields = payload
            .fields
            .iter()
            .map(|(name, data)| (name.clone(), Ipld::Bytes(data.to_vec())))
            .collect();
        let mut map = BTreeMap::new();
        map.insert(
            "priority".to_string(),
            Ipld::Integer(payload.priority as i128),
        );
        map.insert(
            "schemaVersionID".to_string(),
            Ipld::String(payload.collection_version_id.clone()),
        );
        map.insert("fields".to_string(), Ipld::Map(fields));
        Ipld::Map(map)
    }
}

impl From<&CounterDeltaPayload> for Ipld {
    fn from(payload: &CounterDeltaPayload) -> Self {
        let mut map = BTreeMap::new();
        map.insert(
            "fieldName".to_string(),
            Ipld::String(payload.field_name.clone()),
        );
        map.insert(
            "priority".to_string(),
            Ipld::Integer(payload.priority as i128),
        );
        map.insert("nonce".to_string(), Ipld::Integer(payload.nonce as i128));
        map.insert(
            "schemaVersionID".to_string(),
            Ipld::String(payload.collection_version_id.clone()),
        );
        map.insert("data".to_string(), Ipld::Bytes(payload.data.clone()));
        Ipld::Map(map)
    }
}

impl From<&CompositeDeltaPayload> for Ipld {
    fn from(payload: &CompositeDeltaPayload) -> Self {
        let mut map = BTreeMap::new();
        map.insert(
            "schemaVersionID".to_string(),
            Ipld::String(payload.collection_version_id.clone()),
        );
        map.insert(
            "priority".to_string(),
            Ipld::Integer(payload.priority as i128),
        );
        map.insert("status".to_string(), Ipld::Integer(payload.status as i128));
        Ipld::Map(map)
    }
}

impl From<&CollectionDeltaPayload> for Ipld {
    fn from(payload: &CollectionDeltaPayload) -> Self {
        let mut map = BTreeMap::new();
        map.insert(
            "schemaVersionID".to_string(),
            Ipld::String(payload.collection_version_id.clone()),
        );
        map.insert(
            "priority".to_string(),
            Ipld::Integer(payload.priority as i128),
        );
        Ipld::Map(map)
    }
}

impl From<&FieldDefinitionDeltaPayload> for Ipld {
    fn from(payload: &FieldDefinitionDeltaPayload) -> Self {
        let mut map = BTreeMap::new();
        map.insert(
            "priority".to_string(),
            Ipld::Integer(payload.priority as i128),
        );
        if let Some(ref name) = payload.name {
            map.insert("name".to_string(), Ipld::String(name.clone()));
        }
        if let Some(crdt) = payload.crdt {
            map.insert("crdt".to_string(), Ipld::Integer(crdt as i128));
        }
        if let Some(ref name) = payload.custom_crdt {
            map.insert("customCrdt".to_string(), Ipld::String(name.clone()));
        }
        if let Some(sk) = payload.scalar_kind {
            map.insert("scalarKind".to_string(), Ipld::Integer(sk as i128));
        }
        if let Some(ref cid) = payload.collection_id {
            map.insert("collectionID".to_string(), Ipld::String(cid.clone()));
        }
        if let Some(rid) = payload.relative_id {
            map.insert("relativeID".to_string(), Ipld::Integer(rid as i128));
        }
        if payload.is_array {
            map.insert("isArray".to_string(), Ipld::Bool(true));
        }
        if payload.immutable {
            map.insert("immutable".to_string(), Ipld::Bool(true));
        }
        if let Some(ref relation) = payload.policy_relation {
            map.insert("policyRelation".to_string(), Ipld::String(relation.clone()));
        }
        if let Some(ref pieces) = payload.pieces {
            map.insert("pieces".to_string(), Ipld::from(pieces));
        }
        Ipld::Map(map)
    }
}

impl From<&PieceSettingsDelta> for Ipld {
    fn from(settings: &PieceSettingsDelta) -> Self {
        let mut map = BTreeMap::new();
        map.insert("Cutter".to_string(), Ipld::String(settings.cutter.clone()));
        map.insert(
            "Version".to_string(),
            Ipld::Integer(settings.version as i128),
        );
        map.insert(
            "AvgKiB".to_string(),
            Ipld::Integer(settings.avg_kib as i128),
        );
        map.insert(
            "MaxKiB".to_string(),
            Ipld::Integer(settings.max_kib as i128),
        );
        map.insert(
            "MinKiB".to_string(),
            Ipld::Integer(settings.min_kib as i128),
        );
        Ipld::Map(map)
    }
}

impl TryFrom<&CollectionDefinitionDeltaPayload> for Ipld {
    type Error = Error;

    fn try_from(payload: &CollectionDefinitionDeltaPayload) -> Result<Self> {
        let mut map = BTreeMap::new();
        map.insert(
            "priority".to_string(),
            Ipld::Integer(payload.priority as i128),
        );
        if let Some(ref name) = payload.name {
            map.insert("name".to_string(), Ipld::String(name.clone()));
        }
        if let Some(ref query_select) = payload.query_select {
            map.insert("querySelect".to_string(), Ipld::Bytes(query_select.clone()));
        }
        if let Some(ref query_transform) = payload.query_transform {
            map.insert("queryTransform".to_string(), Ipld::Link(*query_transform));
        }
        if let Some(ref governance_root) = payload.governance_root {
            map.insert(
                "governance".to_string(),
                Ipld::String(governance_root.clone()),
            );
        }
        if payload.is_branchable {
            map.insert("branchable".to_string(), Ipld::Bool(true));
        }
        if payload.is_dagless {
            map.insert("dagless".to_string(), Ipld::Bool(true));
        }
        if let Some(ref policy_cid) = payload.policy_cid {
            map.insert("policy".to_string(), Ipld::Link(*policy_cid));
        }
        if !payload.chunked_fields.is_empty() {
            map.insert(
                "chunked".to_string(),
                Ipld::List(payload.chunked_fields.iter().map(Ipld::from).collect()),
            );
        }
        if let Some(ref chunk_of) = payload.chunk_of {
            map.insert("chunkOf".to_string(), Ipld::from(chunk_of.as_ref()));
        }
        if let Some(ref generation) = payload.embedding_generation {
            map.insert(
                "embeddingGeneration".to_string(),
                Ipld::String(generation.clone()),
            );
        }
        if !payload.vector_embeddings.is_empty() {
            map.insert(
                "vectorEmbeddings".to_string(),
                Ipld::List(payload.vector_embeddings.iter().map(Ipld::from).collect()),
            );
        }
        if !payload.vector_index_dimensions.is_empty() {
            map.insert(
                "vectorIndexDimensions".to_string(),
                Ipld::List(
                    payload
                        .vector_index_dimensions
                        .iter()
                        .map(Ipld::from)
                        .collect(),
                ),
            );
        }
        Ok(Ipld::Map(map))
    }
}

impl From<&ChunkedFieldDelta> for Ipld {
    fn from(chunked: &ChunkedFieldDelta) -> Self {
        let mut map = BTreeMap::new();
        map.insert("field".to_string(), Ipld::String(chunked.field.clone()));
        map.insert(
            "maxChars".to_string(),
            Ipld::Integer(chunked.max_chars as i128),
        );
        map.insert(
            "overlap".to_string(),
            Ipld::Integer(chunked.overlap as i128),
        );
        if !is_default_splitter_version(&chunked.splitter_version) {
            map.insert(
                "splitterVersion".to_string(),
                Ipld::Integer(chunked.splitter_version as i128),
            );
        }
        if !is_default_cutter(&chunked.cutter) {
            map.insert("cutter".to_string(), Ipld::String(chunked.cutter.clone()));
        }
        Ipld::Map(map)
    }
}

impl From<&ChunkOfDelta> for Ipld {
    fn from(chunk_of: &ChunkOfDelta) -> Self {
        let mut map = BTreeMap::new();
        map.insert(
            "collection".to_string(),
            Ipld::String(chunk_of.collection.clone()),
        );
        map.insert("field".to_string(), Ipld::String(chunk_of.field.clone()));
        Ipld::Map(map)
    }
}

impl From<&VectorEmbeddingDelta> for Ipld {
    fn from(emb: &VectorEmbeddingDelta) -> Self {
        let mut map = BTreeMap::new();
        map.insert(
            "fieldName".to_string(),
            Ipld::String(emb.field_name.clone()),
        );
        if !emb.fields.is_empty() {
            map.insert(
                "fields".to_string(),
                Ipld::List(emb.fields.iter().cloned().map(Ipld::String).collect()),
            );
        }
        if !emb.model.is_empty() {
            map.insert("model".to_string(), Ipld::String(emb.model.clone()));
        }
        if !emb.provider.is_empty() {
            map.insert("provider".to_string(), Ipld::String(emb.provider.clone()));
        }
        if !emb.template.is_empty() {
            map.insert("template".to_string(), Ipld::String(emb.template.clone()));
        }
        if !emb.url.is_empty() {
            map.insert("url".to_string(), Ipld::String(emb.url.clone()));
        }
        if let Some(max_tokens) = emb.max_tokens {
            map.insert("maxTokens".to_string(), Ipld::Integer(max_tokens as i128));
        }
        Ipld::Map(map)
    }
}

impl From<&VectorIndexDimensionsDelta> for Ipld {
    fn from(index: &VectorIndexDimensionsDelta) -> Self {
        let mut map = BTreeMap::new();
        map.insert("name".to_string(), Ipld::String(index.name.clone()));
        map.insert(
            "dimensions".to_string(),
            Ipld::Integer(index.dimensions as i128),
        );
        Ipld::Map(map)
    }
}

impl From<&Encryption> for Ipld {
    fn from(enc: &Encryption) -> Self {
        let mut map = BTreeMap::new();
        map.insert("key".to_string(), Ipld::Bytes(enc.key.clone()));
        Ipld::Map(map)
    }
}

impl From<&Signature> for Ipld {
    fn from(sig: &Signature) -> Self {
        let mut map = BTreeMap::new();
        map.insert("header".to_string(), Ipld::from(&sig.header));
        map.insert("value".to_string(), Ipld::Bytes(sig.value.clone()));
        Ipld::Map(map)
    }
}

impl From<&SignatureHeader> for Ipld {
    fn from(header: &SignatureHeader) -> Self {
        let mut map = BTreeMap::new();
        let type_str = match header.sig_type {
            SignatureType::ES256K => "ES256K",
            SignatureType::ES256 => "ES256",
            SignatureType::EdDSA => "EdDSA",
            SignatureType::BLSAugV1 => "BLS_AUG_V1",
            SignatureType::MlDsa65 => "ML-DSA-65",
        };
        map.insert("type".to_string(), Ipld::String(type_str.to_string()));
        map.insert("identity".to_string(), Ipld::Bytes(header.identity.clone()));
        Ipld::Map(map)
    }
}
