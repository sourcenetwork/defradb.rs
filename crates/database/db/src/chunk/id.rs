//! Generation-scoped chunk DocID, derived without the embedding vector.
//!
//! Two nodes that embed the same chunk under the same embedding generation
//! derive the exact same DocID regardless of vector differences, so concurrent
//! creates or concurrent embedding switches converge to one chunk document.

use cid::Cid;
use document::{DocID, Document, NormalValue};
use multihash::Multihash;
use schema::{CollectionVersion, CHUNK_HASH_FIELD, CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_ID_FIELD};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

const DOMAIN: &[u8] = b"defra-chunk-id-v2";
const RAW_CODEC: u64 = 0x55;
const SHA2_256_CODE: u64 = 0x12;

/// Generation-scoped DocID for the chunk of `parent` whose text hashes to
/// `hash`, first cut from parent commit `source`, under `collection_id` and
/// embedding `generation` (`""` for the initial generation).
pub fn chunk_doc_id(
    collection_id: &str,
    generation: &str,
    parent: &str,
    source: &str,
    hash: &str,
) -> Result<DocID> {
    let mut bytes = DOMAIN.to_vec();
    // Each part is prefixed by its byte length so distinct 5-tuples never collide.
    for part in [collection_id, generation, parent, source, hash] {
        bytes.extend_from_slice(&(part.len() as u64).to_be_bytes());
        bytes.extend_from_slice(part.as_bytes());
    }
    let digest = Sha256::digest(&bytes);
    let multihash = Multihash::<64>::wrap(SHA2_256_CODE, &digest)
        .map_err(|error| Error::Other(format!("chunk ID: {error}")))?;
    Ok(DocID::new_v0(Cid::new_v1(RAW_CODEC, multihash)))
}

/// Generation-scoped DocID of `chunk` under its collection version `schema`.
pub(crate) fn of_document(schema: &CollectionVersion, chunk: &Document) -> Result<DocID> {
    let field = |name: &str| match chunk.get(name) {
        Some(NormalValue::String(value)) => Ok(value.as_str()),
        _ => Err(Error::Other(format!("a chunk has no {name}"))),
    };
    chunk_doc_id(
        &schema.collection_id,
        schema.embedding_generation.as_deref().unwrap_or(""),
        field(CHUNK_SOURCE_ID_FIELD)?,
        field(CHUNK_SOURCE_CID_FIELD)?,
        field(CHUNK_HASH_FIELD)?,
    )
}
