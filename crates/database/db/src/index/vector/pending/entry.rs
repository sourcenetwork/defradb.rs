//! One pending vector write: its key and value encoding.

use storage::encoding::{decode_uvarint_ascending, encode_uvarint_ascending};

use crate::index::error::{Error, Result};
use crate::index::vector::store::NodeId;

/// The aux kind used for pending entries.
pub const PENDING: u8 = b'p';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingOp {
    Upsert = 1,
    Delete = 2,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingEntry {
    pub id: NodeId,
    pub op: PendingOp,
    pub vector: Vec<f32>,
}

impl PendingEntry {
    pub fn encode(&self) -> Vec<u8> {
        encode_value(self.op, &self.vector)
    }
}

pub fn encode_value(op: PendingOp, vector: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 4 * vector.len());
    out.push(op as u8);
    for element in vector {
        out.extend_from_slice(&element.to_le_bytes());
    }
    out
}

pub fn decode_value(id: NodeId, bytes: &[u8]) -> Result<PendingEntry> {
    let malformed = || Error::MalformedVectorPending {
        node: id.0,
        length: bytes.len(),
    };
    let (&op, rest) = bytes.split_first().ok_or_else(malformed)?;
    if rest.len() % 4 != 0 {
        return Err(malformed());
    }
    let op = match op {
        1 => PendingOp::Upsert,
        2 => PendingOp::Delete,
        op => return Err(Error::UnknownVectorPendingOp { node: id.0, op }),
    };
    let vector = rest
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect();
    Ok(PendingEntry { id, op, vector })
}

pub fn node_key(id: NodeId) -> Vec<u8> {
    encode_uvarint_ascending(Vec::with_capacity(9), id.0)
}

pub fn node_from_key(key: &[u8]) -> Result<NodeId> {
    match decode_uvarint_ascending(key) {
        Ok(([], id)) if id != 0 => Ok(NodeId(id)),
        _ => Err(Error::Other(format!(
            "invalid vector pending key {}",
            hex::encode(key)
        ))),
    }
}
