//! The checks a node from a peer must pass before the walk reads it.

use crate::{
    hash::Hash,
    node::{Node, MAX_CHUNK_BYTES},
};

/// Why a peer's node was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    /// The bytes are not exactly one node's encoding.
    #[error("not a node encoding")]
    Encoding,
    /// The bytes hash to something other than the hash asked for.
    #[error("bytes hash to {0}")]
    Hash(Hash),
    /// The node holds no item.
    #[error("holds no item")]
    Empty,
    /// The node sits at another level than its parent places it.
    #[error("is at level {found}, its parent places it at {expected}")]
    Level { expected: u8, found: u8 },
    /// Two keys are out of order or repeated.
    #[error("keys are not strictly ascending")]
    Unsorted,
    /// The first key is not above the previous sibling's last key.
    #[error("first key is not above the lower bound")]
    BelowLower,
    /// The last key is not the key the parent holds for it.
    #[error("last key differs from its parent's item")]
    LastKey,
    /// An internal item's value is not a 32-byte hash.
    #[error("internal item holds {0} bytes, not a 32-byte hash")]
    ChildHash(usize),
    /// A node names a child the walk already has queued: no tree holds the
    /// same subtree at two places, since their key ranges differ.
    #[error("names a child already queued")]
    Repeated,
    /// The node is bigger than any chunk the tree cuts.
    #[error("items before the last take {0} bytes, past the chunk cap")]
    Oversized(usize),
    /// A root higher than any tree reaches: each level above the leaves at
    /// least halves the items, so a tree has fewer levels than its entries
    /// have bits.
    #[error("root is at level {0}, past {MAX_LEVEL}")]
    TooDeep(u8),
    /// An internal root with a single child, which the tree collapses.
    #[error("internal root holds a single child")]
    Uncollapsed,
}

/// The highest root level a peer may send.
pub const MAX_LEVEL: u8 = 64;

/// Where a node sits in the tree, as its parent says: the level, the key its
/// entries are above (`None` for the leftmost), and its last key (`None` for
/// the root, whose parent does not exist).
pub(crate) struct Place {
    pub(crate) level: Option<u8>,
    pub(crate) lower: Option<Vec<u8>>,
    pub(crate) last: Option<Vec<u8>>,
}

/// The node `bytes` encode, if it hashes to `hash` and fits `place`.
pub(crate) fn check(hash: &Hash, bytes: &[u8], place: &Place) -> Result<Node, Fault> {
    let found = Hash::of(bytes);
    if found != *hash {
        return Err(Fault::Hash(found));
    }
    let node = Node::decode(bytes).map_err(|_| Fault::Encoding)?;
    let (Some(first), Some(last)) = (node.items.first(), node.items.last()) else {
        return Err(Fault::Empty);
    };
    match place.level {
        Some(expected) if expected != node.level => {
            return Err(Fault::Level {
                expected,
                found: node.level,
            });
        }
        None if node.level > MAX_LEVEL => return Err(Fault::TooDeep(node.level)),
        _ => {}
    }
    if node.items.windows(2).any(|pair| pair[0].key >= pair[1].key) {
        return Err(Fault::Unsorted);
    }
    if place
        .lower
        .as_ref()
        .is_some_and(|lower| first.key <= *lower)
    {
        return Err(Fault::BelowLower);
    }
    if place.last.as_ref().is_some_and(|key| last.key != *key) {
        return Err(Fault::LastKey);
    }
    if node.level > 0 {
        if let Some(item) = node.items.iter().find(|item| item.value.len() != 32) {
            return Err(Fault::ChildHash(item.value.len()));
        }
        if place.last.is_none() && node.items.len() == 1 {
            return Err(Fault::Uncollapsed);
        }
    }
    // The chunker closes a chunk once its bytes reach the cap, so the items
    // before the last stayed under it, or were a single item
    // (`ProllyTree.open_bounded`).
    let before = &node.items[..node.items.len() - 1];
    let before_last: usize = before.iter().map(|item| item.encoded_len()).sum();
    if before.len() > 1 && before_last >= MAX_CHUNK_BYTES {
        return Err(Fault::Oversized(before_last));
    }
    Ok(node)
}
