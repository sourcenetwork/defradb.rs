//! Keys of the pieces a value is split into, and of the parts of a piece too
//! big for one value (`families`).
//!
//! A piece key is `f` and the CID of the piece's bytes, a part key is `fp`,
//! that CID and the four big-endian bytes of the part's index, and a list key
//! is `l` and the CID of the list's bytes, so regolith
//! reads and writes both as content addressed (`families`, `Shape::Part`): a
//! put is blind and never conflicts, and two puts of one split piece both
//! commit. `f` is no namespace's byte, as `t` is not (`stores::prolly_nodes`),
//! so pieces are outside the namespaces that `print_dump` and `storage_stats`
//! traverse and no piece key is reported as a peerstore key.

use std::mem::size_of;

/// The bytes every piece key starts with.
const PIECE: u8 = b'f';

/// The bytes every part key of a piece too big for one value starts with.
const PART: &[u8] = b"fp";

/// The bytes every piece list key starts with.
const LIST: u8 = b'l';

/// The byte every seal key starts with, no namespace's own.
const SEAL: u8 = b'k';

/// The key a piece's bytes are stored under, `cid_bytes` their CID.
pub fn piece_key(cid_bytes: &[u8]) -> Vec<u8> {
    let mut key = Vec::with_capacity(1 + cid_bytes.len());
    key.push(PIECE);
    key.extend_from_slice(cid_bytes);
    key
}

/// The key of part `index` of the piece `cid_bytes` names.
pub fn piece_part_key(cid_bytes: &[u8], index: u32) -> Vec<u8> {
    let mut key = Vec::with_capacity(PART.len() + cid_bytes.len() + size_of::<u32>());
    key.extend_from_slice(PART);
    key.extend_from_slice(cid_bytes);
    key.extend_from_slice(&index.to_be_bytes());
    key
}

/// The key a piece list's bytes are stored under, `cid_bytes` their root's CID.
pub fn list_key(cid_bytes: &[u8]) -> Vec<u8> {
    let mut key = Vec::with_capacity(1 + cid_bytes.len());
    key.push(LIST);
    key.extend_from_slice(cid_bytes);
    key
}

/// The key a sealed value's piece key is stored under, `cid_bytes` its root's CID.
pub fn seal_key(cid_bytes: &[u8], key_id: &[u8; 32]) -> Vec<u8> {
    let mut key = Vec::with_capacity(1 + cid_bytes.len() + key_id.len());
    key.push(SEAL);
    key.extend_from_slice(cid_bytes);
    key.extend_from_slice(key_id);
    key
}

#[cfg(test)]
mod tests {
    use super::{list_key, piece_key, piece_part_key, seal_key};
    use crate::namespace::Namespace;

    const CID: &[u8] = b"\x01\x55\x1e\x20\x00\x01\x02\x03";
    const KEY_ID: [u8; 32] = [0xab; 32];

    /// No part key is a piece key: the part prefix outlasts the piece's.
    #[test]
    fn a_piece_and_its_parts_are_named_by_their_cid() {
        assert_eq!(piece_key(CID), [b"f".as_slice(), CID].concat());
        for index in [0u32, 1, 7, u32::MAX] {
            assert_eq!(
                piece_part_key(CID, index),
                [b"fp".as_slice(), CID, index.to_be_bytes().as_slice()].concat()
            );
            assert_eq!(piece_part_key(CID, index).len(), 2 + CID.len() + 4);
        }
        assert_ne!(piece_part_key(CID, 1), piece_key(CID));
        assert_eq!(list_key(CID), [b"l".as_slice(), CID].concat());
        assert_eq!(
            seal_key(CID, &KEY_ID),
            [b"k".as_slice(), CID, &KEY_ID].concat()
        );
    }

    /// A piece and a part key sit in no namespace, so no namespace-scoped pass
    /// reads either as one of its own, and no dump or statistic names them as
    /// one.
    #[test]
    fn a_piece_key_is_in_no_namespace() {
        let namespaces = [
            Namespace::Datastore,
            Namespace::Blockstore,
            Namespace::Headstore,
            Namespace::Systemstore,
            Namespace::Peerstore,
            Namespace::Encstore,
            Namespace::Acpstore,
        ];
        for key in [
            piece_key(CID),
            piece_part_key(CID, 1),
            list_key(CID),
            seal_key(CID, &KEY_ID),
        ] {
            for namespace in namespaces {
                assert_ne!(
                    key.first(),
                    Some(&namespace.prefix()),
                    "{key:?} is read as a {namespace:?} key"
                );
            }
        }
    }
}
