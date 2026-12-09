//! A chunk's DocID, made from what every node agrees on: never its vector.

use cid::Cid;
use document::{DocID, Document, NormalValue};
use multihash::Multihash;
use schema::{CHUNK_HASH_FIELD, CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_ID_FIELD};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

const DOMAIN: &[u8] = b"defra-chunk-id-v1";
const RAW_CODEC: u64 = 0x55;
const SHA2_256_CODE: u64 = 0x12;

/// The DocID of the chunk of `parent` whose text hashes to `hash`, first cut
/// from the parent's commit `source`, in the chunk collection `collection_id`.
/// A switched embedding generation is part of the ID, so a replacement never
/// reuses the DocID of the chunk it replaces.
pub fn chunk_doc_id(
    collection_id: &str,
    parent: &str,
    source: &str,
    hash: &str,
    embedding_generation: Option<&str>,
) -> Result<DocID> {
    let mut bytes = DOMAIN.to_vec();
    // Each part carries its length, so no two lists of parts give the same bytes.
    for part in [collection_id, parent, source, hash] {
        bytes.extend_from_slice(&(part.len() as u64).to_be_bytes());
        bytes.extend_from_slice(part.as_bytes());
    }
    // The original generation keeps the original IDs. A switched generation
    // adds its tagged value, so it cannot collide with an older chunk.
    if let Some(generation) = embedding_generation {
        for part in ["embedding-generation", generation] {
            bytes.extend_from_slice(&(part.len() as u64).to_be_bytes());
            bytes.extend_from_slice(part.as_bytes());
        }
    }
    let digest = Sha256::digest(&bytes);
    let multihash = Multihash::<64>::wrap(SHA2_256_CODE, &digest)
        .map_err(|error| Error::Other(format!("chunk ID: {error}")))?;
    Ok(DocID::new_v0(Cid::new_v1(RAW_CODEC, multihash)))
}

/// The DocID of `chunk`, a document of the chunk collection `collection_id`.
pub(crate) fn of_document(
    collection_id: &str,
    embedding_generation: Option<&str>,
    chunk: &Document,
) -> Result<DocID> {
    let field = |name: &str| match chunk.get(name) {
        Some(NormalValue::String(value)) => Ok(value.as_str()),
        _ => Err(Error::Other(format!("a chunk has no {name}"))),
    };
    chunk_doc_id(
        collection_id,
        field(CHUNK_SOURCE_ID_FIELD)?,
        field(CHUNK_SOURCE_CID_FIELD)?,
        field(CHUNK_HASH_FIELD)?,
        embedding_generation,
    )
}
