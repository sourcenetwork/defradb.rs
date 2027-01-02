//! Byte layout of DiskANN's private keyspace, little-endian throughout.
//!
//! ```text
//! Trained  1 version  4 dimensions  4 m
//! Graph    1 version  1 has entry  8 entry  8 live  8 generation
//! Record   m own code  4 neighbor count  per neighbor: 8 id, m code
//! Deleted  empty: a tombstone awaiting consolidation
//! ```
//!
//! The vectors inserted since the last merge are the build's pending log
//! (`keys::vector_pending_log`), one entry per insert. A delete appends
//! nothing: its entry stays a candidate until a merge, which every search
//! and merge drops by reading the vector.
//!
//! ```text
//! Pending  8 id  m code
//! ```
//!
//! A record carries its neighbours' codes so one read ranks every edge out of
//! a node: the layout of AiSAQ and LM-DiskANN, and the reason the walk needs
//! nothing resident.
//!
//! With resident codes the record holds only ids and each node's code has its
//! own key, which a search loads into memory once:
//!
//! ```text
//! Record   4 neighbor count  per neighbor: 8 id
//! Code     m code of a node in the graph  [4 cluster]
//! ```
//!
//! A resident-codes record is keyed by its cluster, then its id, so the
//! records of a cluster sort together and one page read serves several hops
//! of a walk. The cluster is the last four bytes of the node's code value;
//! a node written before clusters has neither, and its record stays keyed by
//! its id alone:
//!
//! ```text
//! Key      [4 cluster big-endian]  8 id big-endian
//! ```
//!
//! What training fixes and what a merge changes are separate keys: an insert
//! reads only the first, so a merge committing under it cannot abort it.

use crate::index::error::{Error, Result};
use crate::index::vector::store::NodeId;

pub const TRAINED: u8 = b't';
pub const GRAPH_STATE: u8 = b's';
pub const CODEBOOK: u8 = b'b';
pub const GRAPH: u8 = b'g';
pub const DELETED: u8 = b'd';
pub const CODE: u8 = b'c';

const VERSION: u8 = 0x01;
const TRAINED_LEN: usize = 1 + 4 + 4;
const TRAINED_ID_VERSION: u8 = 0x02;
const TRAINED_ID_LEN: usize = TRAINED_LEN + 16;
const GRAPH_STATE_LEN: usize = 1 + 1 + 8 + 8 + 8;

/// What training fixed: the width and the quantizer's subspace count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trained {
    pub dimensions: u32,
    pub m: u32,
    /// Drawn at random by the training that wrote the codebooks, so one value
    /// names one set of codebooks: what a shared quantizer is matched by.
    /// `None` for an index trained before it was recorded.
    pub training: Option<u128>,
}

/// What merges change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GraphState {
    /// Where every walk starts; `None` while the graph is empty.
    pub entry: Option<NodeId>,
    /// Graph records written and not consolidated away.
    pub live: u64,
    /// Merges applied, so a resident code cache knows when to reload.
    pub generation: u64,
}

/// Which committed build an in-memory copy holds or a reader reads: the
/// epoch the build lives in, the training that wrote its codebooks, and the
/// merges applied since. A truncate moves the index to the next epoch, and a
/// reindex clears and trains again within one: both start the generations
/// over, so a generation alone names nothing. `training` is `None` only for
/// an index trained before it was recorded, and every training since records
/// one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub epoch: u32,
    pub training: Option<u128>,
    pub generation: u64,
}

impl Version {
    /// Whether a copy of this version leaves a reader of `wanted` nothing to
    /// load: it is of a later epoch, which only a reader of an old snapshot
    /// lags behind, or of the same epoch and training and at least as new.
    pub fn covers(self, wanted: Version) -> bool {
        self.epoch > wanted.epoch
            || (self.epoch == wanted.epoch
                && self.training == wanted.training
                && self.generation >= wanted.generation)
    }
}

impl Trained {
    /// The version of `graph`, a graph state this training's merges wrote in
    /// `epoch`.
    pub fn version(&self, epoch: u32, graph: &GraphState) -> Version {
        Version {
            epoch,
            training: self.training,
            generation: graph.generation,
        }
    }
}

/// Both halves together, as [`DiskAnn::state`](super::DiskAnn::state) returns them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    /// The epoch the build was read from.
    pub epoch: u32,
    pub dimensions: u32,
    pub m: u32,
    /// [`Trained::training`].
    pub training: Option<u128>,
    pub entry: Option<NodeId>,
    pub live: u64,
    pub generation: u64,
}

impl State {
    pub fn new(epoch: u32, trained: Trained, graph: GraphState) -> Self {
        Self {
            epoch,
            dimensions: trained.dimensions,
            m: trained.m,
            training: trained.training,
            entry: graph.entry,
            live: graph.live,
            generation: graph.generation,
        }
    }

    pub fn version(&self) -> Version {
        Version {
            epoch: self.epoch,
            training: self.training,
            generation: self.generation,
        }
    }

    pub fn graph(&self) -> GraphState {
        GraphState {
            entry: self.entry,
            live: self.live,
            generation: self.generation,
        }
    }
}

pub fn encode_trained(trained: &Trained) -> Vec<u8> {
    let mut buf = Vec::with_capacity(TRAINED_ID_LEN);
    buf.push(match trained.training {
        Some(_) => TRAINED_ID_VERSION,
        None => VERSION,
    });
    buf.extend_from_slice(&trained.dimensions.to_le_bytes());
    buf.extend_from_slice(&trained.m.to_le_bytes());
    if let Some(training) = trained.training {
        buf.extend_from_slice(&training.to_le_bytes());
    }
    buf
}

/// Reads both encodings: the original, and the one that adds the training.
pub fn decode_trained(bytes: &[u8]) -> Result<Trained> {
    let training = match (bytes.first(), bytes.len()) {
        (Some(&VERSION), TRAINED_LEN) => None,
        (Some(&TRAINED_ID_VERSION), TRAINED_ID_LEN) => Some(u128::from_le_bytes(
            bytes[TRAINED_LEN..].try_into().unwrap(),
        )),
        _ => return Err(invalid("unsupported DISKANN trained-state encoding")),
    };
    Ok(Trained {
        dimensions: u32::from_le_bytes(bytes[1..5].try_into().unwrap()),
        m: u32::from_le_bytes(bytes[5..9].try_into().unwrap()),
        training,
    })
}

pub fn encode_graph_state(state: &GraphState) -> Vec<u8> {
    let mut buf = Vec::with_capacity(GRAPH_STATE_LEN);
    buf.push(VERSION);
    buf.push(u8::from(state.entry.is_some()));
    buf.extend_from_slice(&state.entry.map_or(0, |id| id.0).to_le_bytes());
    buf.extend_from_slice(&state.live.to_le_bytes());
    buf.extend_from_slice(&state.generation.to_le_bytes());
    buf
}

pub fn decode_graph_state(bytes: &[u8]) -> Result<GraphState> {
    if bytes.len() != GRAPH_STATE_LEN || bytes[0] != VERSION {
        return Err(invalid("unsupported DISKANN graph-state encoding"));
    }
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    Ok(GraphState {
        entry: (bytes[1] != 0).then(|| NodeId(u64_at(2))),
        live: u64_at(10),
        generation: u64_at(18),
    })
}

/// One node's adjacency, with every code the walk needs to rank it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub code: Vec<u8>,
    pub neighbors: Vec<(NodeId, Vec<u8>)>,
}

pub fn record_key(id: NodeId) -> [u8; 8] {
    id.0.to_be_bytes()
}

/// The bits a cluster tag keeps, so no tag is [`NO_CLUSTER`].
pub const CLUSTER_TAG_MASK: u32 = 0x7fff_ffff;

/// What an in-memory code slot holds for a node without a cluster.
pub const NO_CLUSTER: u32 = u32::MAX;

/// The tag of the cluster `founder` starts: its id cut to 31 bits. Two
/// founders can share a tag, which only puts their clusters side by side:
/// every key still carries the full id.
pub fn cluster_tag(founder: NodeId) -> u32 {
    (founder.0 as u32) & CLUSTER_TAG_MASK
}

/// A graph record's key: the cluster tag then the id, or the id alone for a
/// node without a cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphKey {
    bytes: [u8; 12],
    len: usize,
}

impl std::ops::Deref for GraphKey {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

pub fn graph_key(id: NodeId, cluster: Option<u32>) -> GraphKey {
    let mut bytes = [0u8; 12];
    match cluster {
        Some(tag) => {
            bytes[..4].copy_from_slice(&tag.to_be_bytes());
            bytes[4..].copy_from_slice(&id.0.to_be_bytes());
            GraphKey { bytes, len: 12 }
        }
        None => {
            bytes[..8].copy_from_slice(&id.0.to_be_bytes());
            GraphKey { bytes, len: 8 }
        }
    }
}

/// The id a graph record's key names, in either layout.
pub fn graph_id(key: &[u8]) -> Result<NodeId> {
    match key.len() {
        12 => id_from_key(&key[4..]),
        _ => id_from_key(key),
    }
}

/// A resident code's stored value: the code, then its cluster tag if it has
/// one.
pub fn encode_code(code: &[u8], cluster: Option<u32>) -> Vec<u8> {
    let mut buf = Vec::with_capacity(code.len() + 4);
    buf.extend_from_slice(code);
    if let Some(tag) = cluster {
        buf.extend_from_slice(&tag.to_le_bytes());
    }
    buf
}

/// The code of `m` bytes and the cluster a stored code value holds.
pub fn decode_code(bytes: &[u8], m: usize) -> Result<(&[u8], Option<u32>)> {
    if bytes.len() == m {
        return Ok((bytes, None));
    }
    if bytes.len() != m + 4 {
        return Err(invalid("DISKANN code has the wrong width"));
    }
    let (code, tag) = bytes.split_at(m);
    let tag = u32::from_le_bytes(tag.try_into().unwrap());
    if tag > CLUSTER_TAG_MASK {
        return Err(invalid("DISKANN code names an impossible cluster"));
    }
    Ok((code, Some(tag)))
}

pub fn id_from_key(key: &[u8]) -> Result<NodeId> {
    key.try_into()
        .map(|bytes| NodeId(u64::from_be_bytes(bytes)))
        .map_err(|_| invalid("DISKANN key is not a node id"))
}

pub fn encode_record(record: &Record) -> Vec<u8> {
    let m = record.code.len();
    let mut buf = Vec::with_capacity(m + 4 + record.neighbors.len() * (8 + m));
    buf.extend_from_slice(&record.code);
    buf.extend_from_slice(&(record.neighbors.len() as u32).to_le_bytes());
    for (id, code) in &record.neighbors {
        buf.extend_from_slice(&id.0.to_le_bytes());
        buf.extend_from_slice(code);
    }
    buf
}

/// A record's neighbour count. Every length is checked before it is used, so
/// a corrupt record is an error rather than a panic or a huge allocation.
fn record_count(bytes: &[u8], m: usize) -> Result<usize> {
    let header = m + 4;
    if bytes.len() < header {
        return Err(invalid("DISKANN record is truncated"));
    }
    let count = u32::from_le_bytes(bytes[m..header].try_into().unwrap()) as usize;
    if bytes.len() != header + count.saturating_mul(8 + m) {
        return Err(invalid("DISKANN record length disagrees with its count"));
    }
    Ok(count)
}

/// A record's own code and its edges, borrowed from the record's bytes.
pub struct RecordEdges<'bytes> {
    pub code: &'bytes [u8],
    edges: std::slice::ChunksExact<'bytes, u8>,
}

impl<'bytes> Iterator for RecordEdges<'bytes> {
    type Item = (NodeId, &'bytes [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let chunk = self.edges.next()?;
        Some((
            NodeId(u64::from_le_bytes(chunk[..8].try_into().unwrap())),
            &chunk[8..],
        ))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.edges.size_hint()
    }
}

impl ExactSizeIterator for RecordEdges<'_> {}

pub fn record_edges(bytes: &[u8], m: usize) -> Result<RecordEdges<'_>> {
    record_count(bytes, m)?;
    Ok(RecordEdges {
        code: &bytes[..m],
        edges: bytes[m + 4..].chunks_exact(8 + m),
    })
}

pub fn decode_record(bytes: &[u8], m: usize) -> Result<Record> {
    let edges = record_edges(bytes, m)?;
    Ok(Record {
        code: edges.code.to_vec(),
        neighbors: edges.map(|(id, code)| (id, code.to_vec())).collect(),
    })
}

/// Adds edges to an encoded record in place, writing the bytes that decoding,
/// adding each edge and encoding again would: an edge already there takes the
/// new code, a new one goes on the end, and an edge to `target` is skipped.
/// Returns the record's neighbour count.
pub fn add_edges(
    bytes: &mut Vec<u8>,
    m: usize,
    target: NodeId,
    edges: &[(NodeId, Vec<u8>)],
) -> Result<usize> {
    let header = m + 4;
    let entry = 8 + m;
    let mut count = record_count(bytes, m)?;
    for (id, code) in edges {
        if *id == target {
            continue;
        }
        if code.len() != m {
            return Err(invalid(
                "DISKANN edge code length disagrees with the record",
            ));
        }
        let key = id.0.to_le_bytes();
        match bytes[header..]
            .chunks_exact(entry)
            .position(|e| e[..8] == key)
        {
            Some(at) => {
                let start = header + at * entry + 8;
                bytes[start..start + m].copy_from_slice(code);
            }
            None => {
                bytes.extend_from_slice(&key);
                bytes.extend_from_slice(code);
                count += 1;
            }
        }
    }
    bytes[m..header].copy_from_slice(&(count as u32).to_le_bytes());
    Ok(count)
}

/// A resident-codes record: the neighbours' ids, their codes left behind.
pub fn encode_ids(neighbors: &[(NodeId, Vec<u8>)]) -> Vec<u8> {
    encode_resident_ids(neighbors.iter().map(|(id, _)| *id))
}

/// A resident-codes record of these ids.
pub fn encode_id_list(ids: &[NodeId]) -> Vec<u8> {
    encode_resident_ids(ids.iter().copied())
}

fn encode_resident_ids<I>(ids: I) -> Vec<u8>
where
    I: ExactSizeIterator<Item = NodeId>,
{
    let mut buf = Vec::with_capacity(4 + ids.len() * 8);
    buf.extend_from_slice(&(ids.len() as u32).to_le_bytes());
    for id in ids {
        buf.extend_from_slice(&id.0.to_le_bytes());
    }
    buf
}

/// A resident-codes record's neighbour count, checked against its length.
fn id_count(bytes: &[u8]) -> Result<usize> {
    let Some((count, ids)) = bytes.split_first_chunk::<4>() else {
        return Err(invalid("DISKANN record is truncated"));
    };
    let count = u32::from_le_bytes(*count) as usize;
    if ids.len() != count.saturating_mul(8) {
        return Err(invalid("DISKANN record length disagrees with its count"));
    }
    Ok(count)
}

pub fn decode_ids(bytes: &[u8]) -> Result<Vec<NodeId>> {
    id_count(bytes)?;
    Ok(bytes[4..]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|id| NodeId(u64::from_le_bytes(*id)))
        .collect())
}

/// Adds edges to an encoded resident-codes record in place, writing the ids
/// that adding each edge to the record with codes and dropping the codes
/// again would: an id already there stays, a new one goes on the end, and an
/// edge to `target` is skipped. The edges' codes are not looked at. Returns
/// the record's neighbour count.
pub fn add_ids(bytes: &mut Vec<u8>, target: NodeId, edges: &[(NodeId, Vec<u8>)]) -> Result<usize> {
    let mut count = id_count(bytes)?;
    for (id, _) in edges {
        if *id == target {
            continue;
        }
        let key = id.0.to_le_bytes();
        if !bytes[4..].as_chunks::<8>().0.contains(&key) {
            bytes.extend_from_slice(&key);
            count += 1;
        }
    }
    bytes[..4].copy_from_slice(&(count as u32).to_le_bytes());
    Ok(count)
}

/// The neighbour ids of a record in either layout.
pub fn neighbor_ids(bytes: &[u8], m: usize, resident_codes: bool) -> Result<Vec<NodeId>> {
    if resident_codes {
        return decode_ids(bytes);
    }
    Ok(decode_record(bytes, m)?
        .neighbors
        .into_iter()
        .map(|(id, _)| id)
        .collect())
}

/// One entry of the pending log: a vector inserted, with the code it was
/// given.
pub fn encode_log_entry(id: NodeId, code: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(8 + code.len());
    buf.extend_from_slice(&id.0.to_le_bytes());
    buf.extend_from_slice(code);
    buf
}

/// The vector and code of a pending log entry, which must carry a code of
/// `code_len` bytes.
pub fn decode_log_entry(bytes: &[u8], code_len: usize) -> Result<(NodeId, &[u8])> {
    let Some((id, code)) = bytes.split_first_chunk::<8>() else {
        return Err(invalid("DISKANN pending log entry is truncated"));
    };
    if code.len() != code_len {
        return Err(invalid("DISKANN pending log code has the wrong width"));
    }
    Ok((NodeId(u64::from_le_bytes(*id)), code))
}

fn invalid(message: &str) -> Error {
    Error::Other(format!("vector index: {message}"))
}
