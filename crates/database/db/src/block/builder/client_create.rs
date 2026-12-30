use super::{client_waves::ClientWaves, compute_document_blocks, DocRef, CLIENT_SIGNING};
use defra_core::block::{Block, Signature};
use defra_core::cid_encoding::cid_bytes;
use defra_core::signing::{SigningConfig, SigningKeyType};
use document::Document;
use schema::{CType, CollectionVersion, FieldKind, ScalarKind};
use std::sync::Arc;

/// The client's own signed create graph, prepared before any server challenge.
/// The graph is built from the caller's trusted complete schema and intended
/// document; neither a remote schema version nor challenge is an authority.
/// Existing block signatures can be replayed outside the HTTP conversation.
pub struct ClientCreateSignatures {
    waves: ClientWaves,
    collection: String,
    schema: Arc<CollectionVersion>,
    input: serde_json::Value,
    public_key_hex: String,
    doc_id: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ClientCreateError {
    #[error(transparent)]
    NoHistory(#[from] schema::SchemaError),
    #[error("client signing requires a new unencrypted document without generated fields")]
    UnsupportedDocument,
    #[error("client signing currently requires a local Ed25519 key")]
    UnsupportedSigner,
    #[error("client create graph could not be built: {0}")]
    Build(String),
    #[error("client create graph contains an invalid signature or block")]
    InvalidGraph,
    #[error("invalid or unsigned create evidence")]
    InvalidEvidence,
    #[error("signing wave does not match the client's approved create graph")]
    UnexpectedWave,
}

impl ClientCreateSignatures {
    /// Prepare a graph from explicit JSON input and its locally trusted schema.
    /// Conversion uses the query engine's schema-aware create owner; omitted
    /// defaults and DateTime `UTC_NOW` are rejected before signing.
    pub fn from_input(
        crdts: &crdt::Crdts,
        schema: &CollectionVersion,
        input: &serde_json::Value,
        signer: &SigningConfig,
    ) -> crate::Result<Self> {
        Self::from_input_checked(crdts, schema, input, signer).map_err(crate::Error::from)
    }

    pub(super) fn normalize_input(
        schema: &CollectionVersion,
        input: &serde_json::Value,
    ) -> Option<Document> {
        let input = input.as_object()?;
        if schema.fields.iter().any(|field| {
            if field.default_value.is_some() && !input.contains_key(&field.name) {
                return true;
            }
            let value = input.get(&field.name);
            match &field.kind {
                FieldKind::Scalar(kind) if kind.base_kind() == ScalarKind::NillableDateTime => {
                    value.and_then(serde_json::Value::as_str) == Some("UTC_NOW")
                }
                FieldKind::ScalarArray(kind)
                    if kind.element_kind() == ScalarKind::NillableDateTime =>
                {
                    value
                        .and_then(serde_json::Value::as_array)
                        .is_some_and(|values| {
                            values.iter().any(|value| value.as_str() == Some("UTC_NOW"))
                        })
                }
                _ => false,
            }
        }) {
            return None;
        }
        query::plan::mutation::AddInput {
            fields: input
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        }
        .to_document_with_schema(schema)
        .ok()
    }

    /// Prepare signatures entirely on the client from an approved document.
    /// This bounded form supports LWW scalar and scalar-list fields,
    /// including immutable fields. The caller supplies the trusted schema in
    /// `doc`; this function neither fetches nor authenticates it.
    pub fn new(crdts: &crdt::Crdts, doc: &Document, signer: &SigningConfig) -> crate::Result<Self> {
        Self::new_checked(crdts, doc, signer).map_err(crate::Error::from)
    }

    pub(super) fn build(
        crdts: &crdt::Crdts,
        doc: &Document,
        signer: &SigningConfig,
    ) -> Result<Self, ClientCreateError> {
        let schema = doc.collection();
        schema.require_history(CLIENT_SIGNING)?;
        if doc.id().is_some()
            || doc.head().is_some()
            || doc.is_deleted()
            || schema.is_branchable
            || !schema.vector_embeddings.is_empty()
            || schema.fields.iter().any(|field| {
                field.default_value.is_some() && !doc.values().contains_key(&field.name)
            })
            || doc.values().keys().any(|name| {
                let Some(field) = schema.field_by_name(name) else {
                    return true;
                };
                field.crdt_type != CType::LwwRegister
                    || !matches!(field.kind, FieldKind::Scalar(_) | FieldKind::ScalarArray(_))
                    || doc.pending_op(name).is_some()
            })
        {
            return Err(ClientCreateError::UnsupportedDocument);
        }
        let public =
            crypto::public_key_from_canonical_hex(crypto::KeyType::Ed25519, &signer.public_key_hex)
                .ok_or(ClientCreateError::InvalidGraph)?;
        let blocks =
            compute_document_blocks(crdts, doc, schema, DocRef::new(0, 0), None, Some(signer))
                .map_err(|error| ClientCreateError::Build(error.to_string()))?;
        let extract = |cid: &cid::Cid| -> Result<(Vec<u8>, Vec<u8>), ClientCreateError> {
            let bytes = blocks
                .blockstore_entries
                .iter()
                .find(|(key, _)| key.as_slice() == cid_bytes(cid).as_slice())
                .map(|(_, bytes)| bytes)
                .ok_or(ClientCreateError::InvalidGraph)?;
            let mut block =
                Block::from_dag_cbor(bytes).map_err(|_| ClientCreateError::InvalidGraph)?;
            let signature_cid = block
                .signature
                .take()
                .ok_or(ClientCreateError::InvalidGraph)?;
            let signature_bytes = blocks
                .blockstore_entries
                .iter()
                .find(|(key, _)| key.as_slice() == cid_bytes(&signature_cid).as_slice())
                .map(|(_, bytes)| bytes)
                .ok_or(ClientCreateError::InvalidGraph)?;
            let signature = Signature::from_dag_cbor(signature_bytes)
                .map_err(|_| ClientCreateError::InvalidGraph)?;
            let data = block
                .to_dag_cbor()
                .map_err(|_| ClientCreateError::InvalidGraph)?;
            if signature.header.identity != signer.public_key_hex.as_bytes()
                || !public
                    .verify(&data, &signature.value)
                    .map_err(|_| ClientCreateError::InvalidGraph)?
            {
                return Err(ClientCreateError::InvalidGraph);
            }
            Ok((data, signature.value))
        };
        let mut children = Vec::new();
        let mut child_signatures = Vec::new();
        for cid in &blocks.block_result.field_cids {
            let (block, signature) = extract(cid)?;
            children.push(block);
            child_signatures.push(signature);
        }
        let (composite, composite_signature) = extract(&blocks.block_result.cid)?;
        let input =
            serde_json::to_value(doc.to_map().map_err(|_| ClientCreateError::InvalidGraph)?)
                .map_err(|_| ClientCreateError::InvalidGraph)?;
        Ok(Self {
            collection: schema.name.clone(),
            schema: schema.clone(),
            input,
            public_key_hex: signer.public_key_hex.clone(),
            doc_id: blocks.block_result.doc_id.clone(),
            waves: ClientWaves::new(children, child_signatures, composite, composite_signature),
        })
    }

    pub fn matches_input(&self, collection: &str, input: &serde_json::Value) -> bool {
        self.collection == collection
            && Self::normalize_input(&self.schema, input)
                .and_then(|doc| doc.to_map().ok())
                .and_then(|map| serde_json::to_value(map).ok())
                .is_some_and(|input| self.input == input)
    }

    pub fn public_key_hex(&self) -> &str {
        &self.public_key_hex
    }

    pub fn doc_id(&self) -> &str {
        &self.doc_id
    }

    pub fn is_complete(&self) -> bool {
        self.waves.is_complete()
    }

    pub fn child_blocks(&self) -> &[Vec<u8>] {
        self.waves.children()
    }

    pub fn composite_block(&self) -> &[u8] {
        self.waves.composite()
    }

    /// Export only the public signatures and the exact blocks they approve.
    pub fn evidence(&self) -> super::ClientCreateEvidence {
        super::ClientCreateEvidence {
            public_key_hex: self.public_key_hex.clone(),
            doc_id: self.doc_id.clone(),
            child_blocks: self.waves.children().to_vec(),
            child_signatures: self.waves.child_signatures().to_vec(),
            composite_block: self.waves.composite().to_vec(),
            composite_signature: self.waves.composite_signature().to_vec(),
        }
    }

    /// Return only signatures over the complete expected wave; reject extra,
    /// missing, altered or repeated blocks before releasing any signature.
    pub fn respond<B>(&mut self, wave: &[B]) -> crate::Result<Vec<Vec<u8>>>
    where
        B: AsRef<[u8]>,
    {
        self.respond_checked(wave).map_err(crate::Error::from)
    }
}
impl ClientCreateSignatures {
    pub(crate) fn from_input_checked(
        crdts: &crdt::Crdts,
        schema: &CollectionVersion,
        input: &serde_json::Value,
        signer: &SigningConfig,
    ) -> Result<Self, ClientCreateError> {
        let doc =
            Self::normalize_input(schema, input).ok_or(ClientCreateError::UnsupportedDocument)?;
        Self::new_checked(crdts, &doc, signer)
    }

    pub(crate) fn new_checked(
        crdts: &crdt::Crdts,
        doc: &Document,
        signer: &SigningConfig,
    ) -> Result<Self, ClientCreateError> {
        if signer.key_type != SigningKeyType::Ed25519
            || signer.remote_signer.is_some()
            || signer.private_key_bytes.is_empty()
        {
            return Err(ClientCreateError::UnsupportedSigner);
        }
        Self::build(crdts, doc, signer)
    }

    pub(crate) fn respond_checked<B>(
        &mut self,
        wave: &[B],
    ) -> Result<Vec<Vec<u8>>, ClientCreateError>
    where
        B: AsRef<[u8]>,
    {
        self.waves
            .respond(wave)
            .ok_or(ClientCreateError::UnexpectedWave)
    }
}
