//! The CIDs a stored block links, read from its DAG-CBOR form, whatever kind
//! of block it is: a document's, a collection's, a definition's or a lens's.

use cid::Cid;
use ipld_core::ipld::Ipld;

use super::BackupError;

/// The DAG-CBOR codec: a block of any other codec links nothing.
const DAG_CBOR: u64 = 0x71;

/// Every CID `bytes`, the block `cid` names, links, in the order its
/// DAG-CBOR form holds them. A block of another codec links nothing.
pub(crate) fn links_of(cid: &Cid, bytes: &[u8]) -> Result<Vec<Cid>, BackupError> {
    if cid.codec() != DAG_CBOR {
        return Ok(Vec::new());
    }
    let node: Ipld =
        serde_ipld_dagcbor::from_slice(bytes).map_err(|_| BackupError::UndecodableBlock(*cid))?;
    let mut links = Vec::new();
    let mut pending = vec![&node];
    while let Some(node) = pending.pop() {
        match node {
            Ipld::Link(link) => links.push(*link),
            Ipld::List(items) => pending.extend(items.iter().rev()),
            Ipld::Map(entries) => pending.extend(entries.values().rev()),
            _ => {}
        }
    }
    Ok(links)
}
