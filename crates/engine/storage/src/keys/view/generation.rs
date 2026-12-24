//! `h/vg/[ViewColl]`: which generation of a view is served, which is being
//! built, and whether the view was truncated.

use crate::corekv::Key;
use crate::keys::utils::{decode_uvarint_ascending, encode_uvarint_ascending};

/// The generation key of one view, by its collection short ID, in the
/// headstore namespace (`h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewGenerationKey {
    /// The view collection's short ID.
    pub view: u32,
}

impl ViewGenerationKey {
    const START: &'static [u8] = b"/vg/";

    /// The generation key of the view `view`.
    pub fn new(view: u32) -> Self {
        Self { view }
    }

    /// The key `bytes` names, or `None` for a key of another family, one cut
    /// short, or one with bytes after the view's short ID.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let rest = bytes.strip_prefix(Self::START)?;
        let (rest, view) = decode_uvarint_ascending(rest).ok()?;
        if !rest.is_empty() {
            return None;
        }
        Some(Self {
            view: u32::try_from(view).ok()?,
        })
    }
}

impl Key for ViewGenerationKey {
    fn bytes(&self) -> Vec<u8> {
        encode_uvarint_ascending(Self::START.to_vec(), u64::from(self.view))
    }

    fn to_string(&self) -> String {
        format!("/vg/{}", self.view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generation_key_reads_back_whatever_its_short_id_holds() {
        for view in [0, 1, 47, 239, 240, 2287, 2288, u32::MAX] {
            let key = ViewGenerationKey::new(view);
            assert_eq!(ViewGenerationKey::decode(&key.bytes()), Some(key));
        }
    }

    #[test]
    fn a_key_with_bytes_after_the_short_id_is_not_a_generation_key() {
        let mut bytes = ViewGenerationKey::new(7).bytes();
        bytes.push(b'/');
        assert_eq!(ViewGenerationKey::decode(&bytes), None);
        assert_eq!(ViewGenerationKey::decode(b"/vh/\x07"), None);
    }
}
