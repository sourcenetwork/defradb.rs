//! The families of the store's keys that regolith is told about, declared
//! once.
//!
//! A family is the bytes its keys start with (`h/p/` for the priority
//! index), the parts after them that name the one entity a key belongs to
//! (the document's short ID), each ended by a separator, and the class
//! regolith validates the family's keys by, which for a content-addressed
//! family says what the rest of its keys are. The key classifier (`classifier`)
//! takes the class and the shape from here; the prefix extractor (`prefix`)
//! builds its prefix filters from the entity. Both read this one table, so they
//! cannot disagree on what one document or one collection is.
//!
//! Where an entity ends is decided by the bytes before its end, and the end
//! is a separator or a CID's own length, so every key that starts with an entity's prefix has that
//! same entity. The prefix extractor relies on it: a prefix seek may pass
//! over a table whose filter lacks the entity its prefix names. A key cut
//! short, or malformed, has no entity.

use std::mem::size_of;

use crate::keys::doc_id_index::doc_short_id_len;
use crate::keys::utils::{uvarint_len, SEPARATOR};

/// How regolith validates the keys of a family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Class {
    /// As any key is validated.
    Ordinary,
    /// The key names the bytes of its value, in the shape its family declares.
    ContentAddressed(Shape),
    /// Written only by the commit-ordered append of the arrival journal.
    Log,
}

/// What the bytes after a content-addressed family's start are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    /// The CID of the key's value, and nothing after it.
    Cid,
    /// The CID of a piece's bytes and the four big-endian bytes of the part's
    /// index (`stores::piece_keys`), so the key names the bytes of one part.
    Part,
}

impl Shape {
    /// Whether `rest`, the bytes after the family's start, are this shape. A
    /// key of any other shape names nothing, so it is validated as any other
    /// key: only a key whose bytes its rest fully names is content addressed.
    pub(super) fn matches(self, rest: &[u8]) -> bool {
        // The parse consumes the CID it read, so what is left is whatever the
        // key had after it: nothing for a CID key, the part's index for a part.
        let mut rest = rest;
        if cid::Cid::read_bytes(&mut rest).is_err() {
            return false;
        }
        match self {
            Self::Cid => rest.is_empty(),
            Self::Part => rest.len() == size_of::<u32>(),
        }
    }
}

/// One part of a key that names its entity.
#[derive(Clone, Copy, Debug)]
enum Part {
    /// A document short ID: an ordered uvarint, never zero.
    DocShortId,
    /// Any ordered uvarint: a collection's or an index's short ID.
    Uvarint,
    /// Any text but a separator, at least one byte.
    Text,
    /// These bytes exactly.
    Exactly(&'static [u8]),
    /// A binary CID, which ends at its own length: no separator follows it
    /// in the entity, so a key that ends at the CID has the same entity as
    /// one that goes on after it (`ViewStateKeys`' `entity_vt_marker`,
    /// `entity_vt_item`).
    CidSelf,
}

impl Part {
    /// How many bytes of `rest` this part takes, or `None` when `rest` does
    /// not start with all of it.
    fn len(self, rest: &[u8]) -> Option<usize> {
        match self {
            Self::DocShortId => doc_short_id_len(rest),
            Self::Uvarint => uvarint_len(rest),
            Self::Text => text_len(rest),
            Self::Exactly(bytes) => rest.starts_with(bytes).then_some(bytes.len()),
            Self::CidSelf => {
                let mut read = rest;
                cid::Cid::read_bytes(&mut read).ok()?;
                Some(rest.len() - read.len())
            }
        }
    }

    /// Whether a separator ends this part in an entity.
    fn separated(self) -> bool {
        !matches!(self, Self::CidSelf)
    }
}

/// The length of the text `rest` starts with, up to its separator: at least
/// one byte, and `None` when no separator ends it.
fn text_len(rest: &[u8]) -> Option<usize> {
    rest.iter()
        .position(|&byte| byte == SEPARATOR)
        .filter(|&len| len > 0)
}

/// A family of keys.
#[derive(Debug)]
pub(super) struct Family {
    /// The bytes every key of the family starts with, namespace included.
    start: &'static [u8],
    /// The parts after `start` that name a key's entity, each ended by a
    /// separator unless it ends at its own length. Empty for a family
    /// nothing reads by entity.
    entity: &'static [Part],
    /// How regolith validates the family's keys.
    class: Class,
}

impl Family {
    /// How regolith validates this family's keys.
    pub(super) fn class(&self) -> Class {
        self.class
    }

    /// The bytes of `key` after this family's start.
    pub(super) fn rest<'a>(&self, key: &'a [u8]) -> &'a [u8] {
        key.get(self.start.len()..).unwrap_or_default()
    }

    /// The length of `key`'s entity prefix: the family's start and every
    /// part of the entity with the separator that ends it. `None` for a
    /// family with no entity, and for a key cut short or malformed.
    pub(super) fn entity_len(&self, key: &[u8]) -> Option<usize> {
        if self.entity.is_empty() {
            return None;
        }
        self.entity.iter().try_fold(self.start.len(), |end, part| {
            let end = end + part.len(key.get(end..)?)?;
            if !part.separated() {
                return Some(end);
            }
            (key.get(end) == Some(&SEPARATOR)).then_some(end + 1)
        })
    }
}

const fn family(start: &'static [u8], entity: &'static [Part], class: Class) -> Family {
    Family {
        start,
        entity,
        class,
    }
}

/// Every family, in the order a key is matched against them: the first
/// family whose start the key starts with is the key's family.
///
/// Where one start begins another, the longer comes first: `bm` before `b`,
/// and `d/d/`, `d/del/`, `d/v/`, `d/vi/` and `d/vt/` before `d/`. The order keeps an entity
/// stable as a key grows: a key still shorter than one of the longer starts
/// falls to the shorter family, which names no entity in so few bytes (`b`
/// names none, and `d/` needs six).
static FAMILIES: [Family; 34] = [
    // Block merge markers: decision keys, not blocks.
    family(b"bm", &[], Class::Ordinary),
    // Blocks, keyed by the CID of their bytes (`keys::BlockstoreKey`).
    family(b"b", &[], Class::ContentAddressed(Shape::Cid)),
    // Prolly tree nodes, keyed by the CID of their encoding
    // (`stores::prolly_nodes`). Content addressed: a node never changes.
    family(b"t", &[], Class::ContentAddressed(Shape::Cid)),
    // Parts of a piece too big for one value (`stores::piece_keys`): the CID of
    // the piece and the four bytes of the part's index. Content addressed: the
    // key names the bytes it holds, so the presence check a put makes before
    // it writes a part is not a decision validated at commit, and two puts of
    // one split piece both commit.
    family(b"fp", &[], Class::ContentAddressed(Shape::Part)),
    // Pieces and piece lists, keyed by the CID of their bytes
    // (`stores::piece_keys`, `stores::piece_store`). Content addressed: a piece
    // and a list never change. `f` and `l` are no namespace's byte, so a piece
    // key is in no namespace a dump or a statistic traverses
    // (`stores::prolly_nodes`).
    family(b"f", &[], Class::ContentAddressed(Shape::Cid)),
    family(b"l", &[], Class::ContentAddressed(Shape::Cid)),
    // The key that opens an encrypted value's pieces, by its root's CID
    // (`stores::piece_keys`).
    family(b"k", &[], Class::Ordinary),
    // The arrival journal: one collection's head, rows and once keys.
    family(b"s/arrival/", &[], Class::Log),
    // Durable view outcome batches, action ownership, and parked cleanup.
    family(b"s/view-outcome/", &[], Class::Ordinary),
    // A document's and a collection's head sets, one key each, written only
    // by blind merges (`keys::HeadstoreDocSetKey`, `keys::HeadstoreColSetKey`,
    // `db::block::heads`), and the guards that record a collection block's
    // publication (`keys::HeadstoreColPublishedKey`). Ordinary: a merge is
    // blind at every class, and a set is read without parts, or by the parts
    // of the names a publication decides on.
    family(b"h/hd/", &[], Class::Ordinary),
    family(b"h/hc/", &[], Class::Ordinary),
    family(b"h/rc/", &[], Class::Ordinary),
    // A document's commit priority index (`keys::HeadstorePriorityKey`), whose
    // entry also records a head's publication, and the guards an earlier
    // layout wrote for that, which the head-set migration drops at open.
    family(b"h/p/", &[Part::DocShortId], Class::Ordinary),
    family(b"h/r/", &[Part::DocShortId], Class::Ordinary),
    // A view's generation record (`keys::view::ViewGenerationKey`): which
    // generation serves, which builds, and the truncated mark. Ordinary: a
    // build page, the switch and a truncate decide on it with a validated get.
    family(b"h/vg/", &[], Class::Ordinary),
    // A view group's head key (`keys::ViewGroupHeadKey`), scoped to its view
    // collection and generation.
    family(b"h/vh/", &[Part::Uvarint, Part::Uvarint], Class::Ordinary),
    // A view generation's entry count (`keys::ViewEntryCountKey`). The key
    // ends at the generation, so its entity is the view collection alone.
    family(b"h/vn/", &[Part::Uvarint], Class::Ordinary),
    // A view generation's view-level tree root (`keys::ViewTreeRootKey`).
    // Like the entry count, its entity is the view collection alone.
    family(b"h/vp/", &[Part::Uvarint], Class::Ordinary),
    // A collection's document values, deletion markers and schema versions
    // (`keys::doc_key`, `keys::deleted_doc_key`, a collection's version key).
    family(b"d/d/", &[Part::Text], Class::Ordinary),
    family(b"d/del/", &[Part::Text], Class::Ordinary),
    family(b"d/v/", &[Part::Text], Class::Ordinary),
    // A vector index build's pending log: its head and rows
    // (`keys::vector_pending_log`).
    family(b"d/vplog/", &[], Class::Log),
    // The same log on a store with no namespace, where vector index tests and
    // tools write vector keys unprefixed.
    family(b"/vplog/", &[], Class::Log),
    // A deferred index's pending log: its head and rows
    // (`keys::index_pending_log`), with and without the namespace.
    family(b"d/iplog/", &[], Class::Log),
    family(b"/iplog/", &[], Class::Log),
    // A sync query's log of documents its tree owes an update: its head and
    // rows (`keys::sync_query::sync_query_log`), with and without the
    // namespace.
    family(b"d/sqlog/", &[], Class::Log),
    family(b"/sqlog/", &[], Class::Log),
    // One index's entries, with and without the datastore namespace.
    family(
        b"d/index/",
        &[Part::Uvarint, Part::Uvarint],
        Class::Ordinary,
    ),
    family(b"/index/", &[Part::Uvarint, Part::Uvarint], Class::Ordinary),
    // One collection's DocID bitmap, written only by blind merges and read
    // without parts when a count decides nothing.
    family(b"d/docid-bitmap/", &[Part::Uvarint], Class::Ordinary),
    // The marker that says one collection's DocID bitmap was rebuilt at open.
    family(b"d/docid-bitmap-built/", &[Part::Uvarint], Class::Ordinary),
    // A view item's position (`keys::ViewPositionKey`), scoped to its view
    // collection and generation. Before `d/`, or a generation's range delete
    // could reach document values.
    family(b"d/vi/", &[Part::Uvarint, Part::Uvarint], Class::Ordinary),
    // A staged view version's marker and its fetched items
    // (`keys::ViewStagingKey`), scoped to the view collection and the
    // version's header CID. Before `d/`, for the same reason.
    family(b"d/vt/", &[Part::Uvarint, Part::CidSelf], Class::Ordinary),
    // One collection's field values of one instance (`keys::DataStoreKey`).
    family(b"d/", &[Part::Uvarint, Part::Uvarint], Class::Ordinary),
    // One ACP object's relationship tuples, under their policy
    // (`zanzibar::Relationship::storage_key`), and in the earlier ACP store
    // (`acp::RelationTuple::storage_key`).
    family(
        b"a/zanzibar/",
        &[Part::Text, Part::Exactly(b"rel"), Part::Text, Part::Text],
        Class::Ordinary,
    ),
    family(b"a/acp/", &[Part::Text, Part::Text], Class::Ordinary),
];

/// The family `key` belongs to, or `None` for a key of no declared family.
pub(super) fn family_of(key: &[u8]) -> Option<&'static Family> {
    // Every write is classified, so a key is compared only with the
    // families up to the last one its first byte can start, and with the
    // whole start only of one whose first byte matches.
    let first = key.first()?;
    FAMILIES[..usize::from(FAMILIES_BY_FIRST_BYTE[usize::from(*first)])]
        .iter()
        .find(|family| family.start.first() == Some(first) && key.starts_with(family.start))
}

/// For each first byte of a key, one past the last family whose start begins
/// with it, `0` for none.
static FAMILIES_BY_FIRST_BYTE: [u8; 256] = families_by_first_byte();

const fn families_by_first_byte() -> [u8; 256] {
    assert!(FAMILIES.len() < u8::MAX as usize);
    let mut table = [0u8; 256];
    let mut index = 0;
    while index < FAMILIES.len() {
        table[FAMILIES[index].start[0] as usize] = index as u8 + 1;
        index += 1;
    }
    table
}

/// The length of `key`'s entity prefix, or `None` when its family names no
/// entity, or when it is cut short or malformed.
pub(super) fn entity_len(key: &[u8]) -> Option<usize> {
    family_of(key)?.entity_len(key)
}

/// Keys of every family and of none, cut short or malformed as often as
/// whole: what property tests of the table's readers walk.
#[cfg(test)]
pub(super) fn keys() -> impl proptest::strategy::Strategy<Value = Vec<u8>> {
    use proptest::prelude::*;

    let starts: Vec<Vec<u8>> = FAMILIES
        .iter()
        .flat_map(|family| (0..=family.start.len()).map(|len| family.start[..len].to_vec()))
        .collect();
    let pieces: Vec<Vec<u8>> = [
        b"/".as_slice(),
        b"rel/",
        b"7/",
        b"12/",
        b"\x01/",
        b"\xf0\x2f/",
        b"\xf9\x00\x01/",
        b"\x00/",
        b"\xf9\x00\x00/",
        b"users/",
        b"bae-1/",
        b"x",
        // A grouping ID that is all separators, as a hash may be.
        &[b'/'; 32],
    ]
    .iter()
    .map(|piece| piece.to_vec())
    .collect();
    let piece = prop_oneof![
        proptest::sample::select(pieces),
        any::<u8>().prop_map(|byte| vec![byte]),
    ];
    (
        proptest::sample::select(starts),
        proptest::collection::vec(piece, 0..8),
    )
        .prop_map(|(mut key, pieces)| {
            for piece in pieces {
                key.extend(piece);
            }
            key
        })
}

#[cfg(test)]
mod tests;
