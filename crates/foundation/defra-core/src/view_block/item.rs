//! The view item: one output document of a group version.

use cid::Cid;

use super::cbor::{self, Fields};
use super::error::ViewBlockError;
use super::header::GroupHeader;
use super::output::OutputDocument;
use crate::block::generate_cid_from_bytes;
use crate::Result;

/// A view item, as a logical block.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewItem {
    /// Its group header's CID.
    pub group: Cid,
    /// Its output index within the group version.
    pub index: u64,
    /// The output document.
    pub output: OutputDocument,
    /// Its view definition's CID.
    pub view: Cid,
}

impl ViewItem {
    /// The canonical DAG-CBOR bytes: keys `view`, `group`, `index`, `output`,
    /// every map in the output with its keys in canonical order.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        cbor::map_head(&mut out, 4);
        cbor::text(&mut out, "view");
        cbor::link(&mut out, &self.view)?;
        cbor::text(&mut out, "group");
        cbor::link(&mut out, &self.group)?;
        cbor::text(&mut out, "index");
        cbor::uint(&mut out, self.index);
        cbor::text(&mut out, "output");
        cbor::map(&mut out, self.output.entries())?;
        Ok(out)
    }

    /// The canonical bytes and their CID.
    pub fn encode_with_cid(&self) -> Result<(Vec<u8>, Cid)> {
        let bytes = self.encode()?;
        let cid = generate_cid_from_bytes(&bytes)?;
        Ok((bytes, cid))
    }

    /// Reads an item from any DAG-CBOR the library takes, field by field. An
    /// `output` that is not a map is no view item.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut fields = Fields::decode(bytes, "view item")?;
        Ok(Self {
            view: fields.cid("view")?,
            group: fields.cid("group")?,
            index: fields.uint("index")?,
            output: OutputDocument::from_entries(fields.map("output")?)?,
        })
    }

    /// The receiver's check: decodes `bytes`, re-encodes what it read, and
    /// takes the item only if the two are the same bytes.
    pub fn accept(bytes: &[u8]) -> Result<Self> {
        let item = Self::decode(bytes)?;
        if item.encode()? != bytes {
            return Err(ViewBlockError::NotCanonical.into());
        }
        Ok(item)
    }

    /// Checks the item is one of the version `header`, named `header_cid`:
    /// it names that header and its definition, and its index is below the
    /// header's output count.
    pub fn check_in_version(&self, header_cid: &Cid, header: &GroupHeader) -> Result<()> {
        if self.group != *header_cid {
            return Err(ViewBlockError::ItemGroupMismatch {
                item: self.group,
                header: *header_cid,
            }
            .into());
        }
        if self.view != header.view {
            return Err(ViewBlockError::ItemViewMismatch {
                item: self.view,
                header: header.view,
            }
            .into());
        }
        if self.index >= header.count {
            return Err(ViewBlockError::ItemIndexOutOfRange {
                index: self.index,
                count: header.count,
            }
            .into());
        }
        Ok(())
    }
}
