//! The input group header: a group version's kind, key, history and member
//! tree root.

use cid::Cid;

use super::canonical::Reader;
use super::cbor::{self, Fields};
use super::error::ViewBlockError;
use super::grouping::{GroupKind, GroupShape, GroupingId};
use crate::block::{generate_cid_from_bytes, DAG_CBOR_CODEC, SHA2_256_CODE};
use crate::Result;

/// An input group header, as a logical block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupHeader {
    /// The kind tag, as the block holds it: never cut to a byte.
    pub kind: u64,
    /// The key bytes the grouping ID hashes.
    pub key: Vec<u8>,
    /// Its height in the group's history: one more than its highest parent.
    pub priority: u64,
    /// How many view items it has.
    pub count: u64,
    /// The versions it follows. The block lists each once, sorted by binary
    /// bytes, whatever order they are given in here.
    pub parents: Vec<Cid>,
    /// Its member tree's root, or `None` for an empty member tree.
    pub root: Option<Cid>,
    /// Its view definition.
    pub view: Cid,
}

impl GroupHeader {
    /// The canonical DAG-CBOR bytes: keys `key`, `kind`, `root`, `view`,
    /// `count`, `parents`, `priority`, the parents each once and sorted.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let parents = sort_parents(&self.parents);
        let mut out = Vec::new();
        cbor::map_head(&mut out, 7);
        cbor::text(&mut out, "key");
        cbor::bytes(&mut out, &self.key);
        cbor::text(&mut out, "kind");
        cbor::uint(&mut out, self.kind);
        cbor::text(&mut out, "root");
        match &self.root {
            Some(root) => cbor::link(&mut out, root)?,
            None => cbor::null(&mut out),
        }
        cbor::text(&mut out, "view");
        cbor::link(&mut out, &self.view)?;
        cbor::text(&mut out, "count");
        cbor::uint(&mut out, self.count);
        cbor::text(&mut out, "parents");
        cbor::array_head(&mut out, parents.len());
        for parent in &parents {
            cbor::link(&mut out, parent)?;
        }
        cbor::text(&mut out, "priority");
        cbor::uint(&mut out, self.priority);
        Ok(out)
    }

    /// The canonical bytes and their CID.
    pub fn encode_with_cid(&self) -> Result<(Vec<u8>, Cid)> {
        let bytes = self.encode()?;
        let cid = generate_cid_from_bytes(&bytes)?;
        Ok((bytes, cid))
    }

    /// Reads a header from any DAG-CBOR the library takes, field by field.
    /// It does not check the bytes are canonical: [`GroupHeader::accept`] does.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut fields = Fields::decode(bytes, "group header")?;
        Ok(Self {
            key: fields.bytes("key")?,
            kind: fields.uint("kind")?,
            root: fields.optional_cid("root")?,
            view: fields.cid("view")?,
            count: fields.uint("count")?,
            parents: fields.cids("parents")?,
            priority: fields.uint("priority")?,
        })
    }

    /// The most versions a header names as its parents. Every node must share
    /// it, as it decides which headers are valid (`ViewHistoryLimits`). A
    /// writer merging more names the best of them
    /// (`defra.view.sync.admission.parents_limit`).
    pub const MAX_PARENTS: usize = 1_024;

    /// The receiver's check: takes the header only if `bytes` are the
    /// canonical encoding of it. Parents that are too many, named twice, out
    /// of order, or no header's CID are refused by name; nothing is repaired.
    pub fn accept(bytes: &[u8]) -> Result<Self> {
        let mut block = Reader::new(bytes);
        block.map(7)?;
        block.key("key")?;
        let key = block.bytes()?.to_vec();
        block.key("kind")?;
        let kind = block.uint()?;
        block.key("root")?;
        let root = block.optional_link()?;
        block.key("view")?;
        let view = block.link()?;
        block.key("count")?;
        let count = block.uint()?;
        block.key("parents")?;
        let parents = block
            .links(Self::MAX_PARENTS)?
            .ok_or(ViewBlockError::TooManyParents {
                limit: Self::MAX_PARENTS,
            })?;
        block.key("priority")?;
        let priority = block.uint()?;
        block.end()?;
        check_parents(&parents)?;
        if let Some(parent) = parents.iter().find(|parent| !names_a_header(parent)) {
            return Err(ViewBlockError::ParentNotAHeader(*parent).into());
        }
        Ok(Self {
            kind,
            key,
            priority,
            count,
            parents,
            root,
            view,
        })
    }

    /// The most outputs a version can hold: an output index is 32 bits, and
    /// the last one marks a group with no output (`ViewStagingMarker`'s
    /// `index_fits`).
    pub const MAX_OUTPUTS: u64 = u32::MAX as u64;

    /// The receiver's checks on a header for a view of `shape`: its bytes are
    /// canonical ([`GroupHeader::accept`]), its kind and key fit the view
    /// ([`GroupShape::check`]), and it names no more than
    /// [`GroupHeader::MAX_OUTPUTS`] outputs.
    pub fn admit(bytes: &[u8], shape: &GroupShape) -> Result<Self> {
        let header = Self::accept(bytes)?;
        shape.check(header.kind, &header.key)?;
        if header.count > Self::MAX_OUTPUTS {
            return Err(ViewBlockError::TooManyOutputs {
                count: header.count,
                limit: Self::MAX_OUTPUTS,
            }
            .into());
        }
        Ok(header)
    }

    /// The grouping ID, `SHA-256(kind tag ‖ key)`, derived and never stored.
    /// A kind above 6 names no group, and is never cut to a byte.
    pub fn grouping_id(&self) -> Result<GroupingId> {
        let kind = GroupKind::from_tag(self.kind)?;
        Ok(GroupingId::derive(kind, &self.key))
    }
}

/// A header's parents as it writes them: each once, sorted by their binary
/// CID bytes (not their string form, whose order differs for base32).
pub fn sort_parents(parents: &[Cid]) -> Vec<Cid> {
    let mut keyed: Vec<(Vec<u8>, Cid)> = parents.iter().map(|cid| (cid.to_bytes(), *cid)).collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.dedup_by(|a, b| a.0 == b.0);
    keyed.into_iter().map(|(_, cid)| cid).collect()
}

/// Whether `cid` has the form of every group header's CID. Any other names no
/// header, and a short one would let a small header name many parents.
fn names_a_header(cid: &Cid) -> bool {
    cid.version() == cid::Version::V1
        && cid.codec() == DAG_CBOR_CODEC
        && cid.hash().code() == SHA2_256_CODE
        && cid.hash().size() == 32
}

/// Checks received parents are each named once, in binary byte order.
pub fn check_parents(parents: &[Cid]) -> Result<()> {
    let keys: Vec<Vec<u8>> = parents.iter().map(Cid::to_bytes).collect();
    let mut sorted = true;
    for pair in keys.windows(2) {
        if pair[0] >= pair[1] {
            sorted = false;
        }
    }
    if sorted {
        return Ok(());
    }
    let mut unique = keys.clone();
    unique.sort();
    unique.dedup();
    if unique.len() < keys.len() {
        Err(ViewBlockError::ParentsRepeated.into())
    } else {
        Err(ViewBlockError::ParentsUnsorted.into())
    }
}
