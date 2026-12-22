//! Group kinds and keys, and the grouping ID derived from them.

use cid::Cid;
use sha2::{Digest, Sha256};

use super::error::ViewBlockError;
use crate::Result;

/// The bytes of a docID's UUID, as a key holds them.
pub type DocIdBytes = [u8; 16];

/// The seven kinds of input group, by their tag byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum GroupKind {
    /// A group of one source document.
    Source = 0x00,
    /// The root of a query with relations and no aggregates.
    Root = 0x01,
    /// The one host an aggregate hangs off.
    Host = 0x02,
    /// Several hosts, in query order.
    HostTuple = 0x03,
    /// The `groupBy` values.
    GroupBy = 0x04,
    /// What a lens's `group` export returned.
    LensFn = 0x05,
    /// The whole view, for an All-scope view.
    Collection = 0x06,
}

impl GroupKind {
    /// The kind a header's tag names, compared as the whole integer: 260 is
    /// no kind, never 4.
    pub fn from_tag(tag: u64) -> Result<Self> {
        Ok(match tag {
            0 => Self::Source,
            1 => Self::Root,
            2 => Self::Host,
            3 => Self::HostTuple,
            4 => Self::GroupBy,
            5 => Self::LensFn,
            6 => Self::Collection,
            _ => return Err(ViewBlockError::UnknownKind(tag).into()),
        })
    }

    /// The tag byte.
    pub fn tag(self) -> u8 {
        self as u8
    }
}

/// A group's 32-byte identity: `SHA-256(kind tag ‖ key bytes)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupingId(pub [u8; 32]);

impl GroupingId {
    /// Derives the grouping ID of a kind and the key bytes a header holds.
    pub fn derive(kind: GroupKind, key: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update([kind.tag()]);
        hasher.update(key);
        Self(hasher.finalize().into())
    }
}

/// A group's kind and key, as a node that computes the view knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupKey {
    /// A group of one source document.
    Source(DocIdBytes),
    /// A root document's group.
    Root(DocIdBytes),
    /// A host's group.
    Host(DocIdBytes),
    /// One slot per host in query order; `None` for a missing host.
    HostTuple(Vec<Option<DocIdBytes>>),
    /// The `groupBy` values, each in its typed, self-delimiting encoding,
    /// one after another in the query's `groupBy` order.
    GroupBy(Vec<u8>),
    /// The bytes the lens's `group` export returned.
    LensFn(Vec<u8>),
    /// The view's collection ID.
    Collection(Cid),
}

impl GroupKey {
    /// The kind of this group.
    pub fn kind(&self) -> GroupKind {
        match self {
            Self::Source(_) => GroupKind::Source,
            Self::Root(_) => GroupKind::Root,
            Self::Host(_) => GroupKind::Host,
            Self::HostTuple(_) => GroupKind::HostTuple,
            Self::GroupBy(_) => GroupKind::GroupBy,
            Self::LensFn(_) => GroupKind::LensFn,
            Self::Collection(_) => GroupKind::Collection,
        }
    }

    /// The key bytes a header holds: the raw key, except that `groupBy`
    /// values and lens bytes, of any size, are their 32-byte SHA-256.
    pub fn key_bytes(&self) -> Vec<u8> {
        match self {
            Self::Source(doc) | Self::Root(doc) | Self::Host(doc) => doc.to_vec(),
            Self::HostTuple(slots) => {
                let mut key = Vec::with_capacity(slots.len() * 17);
                for slot in slots {
                    match slot {
                        Some(doc) => {
                            key.push(0x01);
                            key.extend_from_slice(doc);
                        }
                        None => key.push(0x00),
                    }
                }
                key
            }
            Self::GroupBy(values) => Sha256::digest(values).to_vec(),
            Self::LensFn(bytes) => Sha256::digest(bytes).to_vec(),
            Self::Collection(cid) => cid.to_bytes(),
        }
    }

    /// The grouping ID.
    pub fn grouping_id(&self) -> GroupingId {
        GroupingId::derive(self.kind(), &self.key_bytes())
    }
}

/// The one kind a view's groups use, as its query shape and lens fix it,
/// with what else the definition says about its keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupShape {
    /// One group per source document.
    Source,
    /// One group per root document.
    Root,
    /// One group per host.
    Host,
    /// One group per tuple of this many hosts.
    HostTuple { hosts: usize },
    /// One group per combination of `groupBy` values.
    GroupBy,
    /// One group per value of the lens's `group` export.
    LensFn,
    /// One group for the whole view, keyed by its collection ID.
    Collection(Cid),
}

impl GroupShape {
    /// The kind this shape's groups have.
    pub fn kind(&self) -> GroupKind {
        match self {
            Self::Source => GroupKind::Source,
            Self::Root => GroupKind::Root,
            Self::Host => GroupKind::Host,
            Self::HostTuple { .. } => GroupKind::HostTuple,
            Self::GroupBy => GroupKind::GroupBy,
            Self::LensFn => GroupKind::LensFn,
            Self::Collection(_) => GroupKind::Collection,
        }
    }

    /// Checks a header's kind and key fit this view: the kind, as the whole
    /// integer the header holds, is the view's, and the key has its form.
    pub fn check(&self, kind: u64, key: &[u8]) -> Result<()> {
        let expected = self.kind();
        if kind != u64::from(expected.tag()) {
            return Err(ViewBlockError::WrongKind {
                kind,
                expected: expected.tag(),
            }
            .into());
        }
        let fits = match self {
            Self::Source | Self::Root | Self::Host => key.len() == 16,
            Self::HostTuple { hosts } => host_slots(key) == Some(*hosts),
            Self::GroupBy | Self::LensFn => key.len() == 32,
            Self::Collection(id) => key == id.to_bytes().as_slice(),
        };
        if fits {
            Ok(())
        } else {
            Err(ViewBlockError::WrongKeyShape {
                kind: expected.tag(),
                len: key.len(),
            }
            .into())
        }
    }
}

/// How many host slots `key` is made of, or `None` if it is not slots.
fn host_slots(mut key: &[u8]) -> Option<usize> {
    let mut slots = 0;
    while let Some((&marker, rest)) = key.split_first() {
        key = match marker {
            0x00 => rest,
            0x01 if rest.len() >= 16 => &rest[16..],
            _ => return None,
        };
        slots += 1;
    }
    Some(slots)
}
