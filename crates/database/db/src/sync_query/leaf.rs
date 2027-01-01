//! A tree entry's value: the document's merged composite heads
//! (`proofs/lean/SyncQueryEncoding.lean`).

use cid::Cid;

/// The version byte every leaf value starts with.
pub(crate) const LEAF_VERSION: u8 = 1;

/// Appends `n` as an unsigned LEB128 varint.
pub(crate) fn put_uvarint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push((n as u8) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

/// Appends `bytes` after its length, so a field ends where its length says.
pub(crate) fn put_framed(out: &mut Vec<u8>, bytes: &[u8]) {
    put_uvarint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// The leaf value of a document whose composite heads are `heads`: the
/// version byte, the number of distinct heads, then each head's CID framed by
/// its length, sorted by its bytes. Equal head sets give equal bytes whatever
/// order they come in.
pub(crate) fn leaf_value(heads: &[Cid]) -> Vec<u8> {
    let mut cids: Vec<Vec<u8>> = heads.iter().map(Cid::to_bytes).collect();
    cids.sort_unstable();
    cids.dedup();
    let mut out = Vec::with_capacity(2 + cids.iter().map(|cid| cid.len() + 1).sum::<usize>());
    out.push(LEAF_VERSION);
    put_uvarint(&mut out, cids.len() as u64);
    for cid in &cids {
        put_framed(&mut out, cid);
    }
    out
}
