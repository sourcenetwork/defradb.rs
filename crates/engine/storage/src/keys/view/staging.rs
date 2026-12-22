use cid::Cid;

use super::read::{separator, uvarint_u32, view_prefix};
use crate::corekv::Key;
use crate::keys::utils::{encode_uvarint_ascending, SEPARATOR};

/// A staging key: the marker of a version received but not admitted yet,
/// or one of its fetched items (`ViewStateKeys`' `d/vt/`).
///
/// Structure: `/vt/[ViewCollShortID]/[header CID]` for the marker and
/// `/vt/[ViewCollShortID]/[header CID]/[output index]` for an item, under
/// the datastore namespace (`d/vt/`). The header CID is its binary form,
/// which ends at its own length, so a marker key ends right after it and an
/// item key goes on with a separator and the index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewStagingKey {
    /// The view collection's short ID.
    pub view_collection: u32,
    /// The staged version's header CID.
    pub header: Cid,
    /// The item's output index, or `None` for the version's marker.
    pub output_index: Option<u32>,
}

impl ViewStagingKey {
    /// The start of every staging key.
    pub const START: &'static [u8] = b"/vt/";

    /// The marker of the version whose header is `header`.
    pub fn marker(view_collection: u32, header: Cid) -> Self {
        Self {
            view_collection,
            header,
            output_index: None,
        }
    }

    /// One fetched item of the version whose header is `header`.
    pub fn item(view_collection: u32, header: Cid, output_index: u32) -> Self {
        Self {
            view_collection,
            header,
            output_index: Some(output_index),
        }
    }

    /// Every staging key of one view.
    pub fn view_prefix(view_collection: u32) -> Vec<u8> {
        view_prefix(Self::START, view_collection)
    }

    /// Every item key of one staged version, its marker excluded.
    pub fn items_prefix(view_collection: u32, header: &Cid) -> Vec<u8> {
        let mut buf = Self::marker(view_collection, *header).bytes();
        buf.push(SEPARATOR);
        buf
    }

    /// Whether this is a version's marker rather than one of its items.
    pub fn is_marker(&self) -> bool {
        self.output_index.is_none()
    }

    /// Reads back a key [`Key::bytes`] wrote. `None` for any other bytes,
    /// a key cut short or one with bytes after its CID or its index.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let rest = bytes.strip_prefix(Self::START)?;
        let (view_collection, rest) = uvarint_u32(rest)?;
        let mut rest = separator(rest)?;
        let header = Cid::read_bytes(&mut rest).ok()?;
        if rest.is_empty() {
            return Some(Self::marker(view_collection, header));
        }
        let (output_index, rest) = uvarint_u32(separator(rest)?)?;
        rest.is_empty()
            .then_some(Self::item(view_collection, header, output_index))
    }
}

impl Key for ViewStagingKey {
    fn bytes(&self) -> Vec<u8> {
        let mut buf = Self::view_prefix(self.view_collection);
        buf.extend_from_slice(&self.header.to_bytes());
        match self.output_index {
            None => buf,
            Some(index) => {
                buf.push(SEPARATOR);
                encode_uvarint_ascending(buf, u64::from(index))
            }
        }
    }

    fn to_string(&self) -> String {
        match self.output_index {
            None => format!("/vt/{}/{}", self.view_collection, self.header),
            Some(index) => format!("/vt/{}/{}/{}", self.view_collection, self.header, index),
        }
    }
}
