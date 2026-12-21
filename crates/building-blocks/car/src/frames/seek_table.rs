//! The Zstandard seek table: one entry per frame, then a count, a descriptor
//! and the seekable magic.
//!
//! Each entry names a frame's compressed size and its uncompressed size, so a
//! reader can resume at any frame. The table itself is a skippable frame, which
//! a plain zstd decoder runs past.

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

/// The skippable-frame magic a seek table starts with.
pub const SKIPPABLE_MAGIC: u32 = 0x184D_2A5E;
/// The Zstandard seekable format's magic, which ends the seek table.
pub const SEEKABLE_MAGIC: u32 = 0x8F92_EAB1;
/// A seek table's footer: the frame count, the descriptor byte and the magic.
pub const FOOTER_LEN: usize = 4 + 1 + 4;
/// A skippable frame's header: its magic and the length of what follows.
pub const SKIPPABLE_HEADER_LEN: usize = 8;
/// One seek table entry without a checksum: the compressed and uncompressed size.
pub const ENTRY_LEN: usize = 8;
/// The descriptor byte every table this crate writes has: no reserved bits and
/// the per-frame checksums off, since each zstd frame carries its own.
pub const DESCRIPTOR: u8 = 0;

/// One frame's sizes: on disk and once decompressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeekTableEntry {
    pub compressed: u32,
    pub uncompressed: u32,
}

/// A running count and digest of the entries a reader has seen.
///
/// A reader keeps this instead of every entry, so a stream of frames costs a
/// fixed amount of memory rather than eight bytes per frame.
#[derive(Debug, Clone)]
pub struct EntryFingerprint {
    count: u32,
    hasher: Sha256,
}

impl PartialEq for EntryFingerprint {
    fn eq(&self, other: &Self) -> bool {
        self.count == other.count && self.digest() == other.digest()
    }
}

impl Eq for EntryFingerprint {}

impl Default for EntryFingerprint {
    fn default() -> Self {
        Self {
            count: 0,
            hasher: Sha256::new(),
        }
    }
}

impl EntryFingerprint {
    /// A fingerprint with no entries.
    pub fn new() -> Self {
        Self::default()
    }

    /// Folds one entry in, in file order.
    ///
    /// The count is checked before the hash is fed, so a refused entry leaves
    /// both as they were: a count that excludes an entry the digest includes
    /// would describe no stream.
    pub fn push(&mut self, entry: SeekTableEntry) -> Result<()> {
        let count = self
            .count
            .checked_add(1)
            .ok_or_else(|| Error::SeekTable("too many frames".to_string()))?;
        self.hasher.update(entry.compressed.to_le_bytes());
        self.hasher.update(entry.uncompressed.to_le_bytes());
        self.count = count;
        Ok(())
    }

    /// The number of entries folded in.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// SHA-256 over the entries' bytes, in file order.
    pub fn digest(&self) -> [u8; 32] {
        self.hasher.clone().finalize().into()
    }
}

/// The bytes a table takes from its payload length, weighed against `isize_max`:
/// the largest buffer the target can allocate.
///
/// The limit is a parameter rather than `isize::MAX` read here, so the 32-bit
/// refusal can be exercised on a 64-bit host, where the same numbers are
/// representable.
fn encoded_len_of(payload: u32, isize_max: u64) -> Result<usize> {
    let total = u64::from(payload)
        .checked_add(SKIPPABLE_HEADER_LEN as u64)
        .filter(|total| *total <= isize_max)
        .ok_or_else(|| Error::SeekTable("too many frames".to_string()))?;
    usize::try_from(total).map_err(|_| Error::SeekTable("too many frames".to_string()))
}

/// The canonical bytes of one entry, which the fingerprint hashes.
fn encode_entry(entry: SeekTableEntry) -> [u8; ENTRY_LEN] {
    let mut bytes = [0u8; ENTRY_LEN];
    bytes[..4].copy_from_slice(&entry.compressed.to_le_bytes());
    bytes[4..].copy_from_slice(&entry.uncompressed.to_le_bytes());
    bytes
}

/// A parsed Zstandard seek table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeekTable {
    entries: Vec<SeekTableEntry>,
}

/// Where a frame starts in each of a file's two coordinate spaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameOffsets {
    /// The frame's first byte in the compressed file.
    pub compressed: u64,
    /// The frame's first byte in the decompressed stream.
    pub uncompressed: u64,
}

impl SeekTable {
    /// A table over the frames' sizes, in file order.
    pub fn new(entries: Vec<SeekTableEntry>) -> Self {
        Self { entries }
    }

    /// The table's frames.
    pub fn entries(&self) -> &[SeekTableEntry] {
        &self.entries
    }

    /// The number of frames the table describes.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when the table describes no frames.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The bytes the table's entries keep.
    ///
    /// A reader that holds the table holds this, over its input bound, so its
    /// memory report counts it.
    pub fn held(&self) -> usize {
        self.entries
            .capacity()
            .saturating_mul(std::mem::size_of::<SeekTableEntry>())
    }

    /// The fingerprint of the table's entries.
    pub fn fingerprint(&self) -> Result<EntryFingerprint> {
        let mut fingerprint = EntryFingerprint::new();
        for entry in &self.entries {
            fingerprint.push(*entry)?;
        }
        Ok(fingerprint)
    }

    /// The table's bytes: the skippable frame header, its entries, then the
    /// footer.
    pub fn encode(&self) -> Result<Vec<u8>> {
        Self::encode_entries(&self.entries)
    }

    /// The bytes of a table over `entries`, before one is built.
    ///
    /// A writer weighs the entries it holds before it commits the next frame's,
    /// so a table a `u32` payload cannot name is refused before a frame the table
    /// could not describe is written.
    pub fn encode_entries(entries: &[SeekTableEntry]) -> Result<Vec<u8>> {
        let encoded_len = Self::encoded_len(entries.len())?;
        let payload_len = Self::payload_len(entries.len())?;
        let count = u32::try_from(entries.len())
            .map_err(|_| Error::SeekTable("too many frames".to_string()))?;
        let mut out = Vec::with_capacity(encoded_len);
        out.extend_from_slice(&SKIPPABLE_MAGIC.to_le_bytes());
        out.extend_from_slice(&payload_len.to_le_bytes());
        for entry in entries {
            out.extend_from_slice(&encode_entry(*entry));
        }
        out.extend_from_slice(&count.to_le_bytes());
        out.push(DESCRIPTOR);
        out.extend_from_slice(&SEEKABLE_MAGIC.to_le_bytes());
        Ok(out)
    }

    /// The bytes a table over `frames` entries takes encoded: its skippable
    /// header, its payload and its footer.
    ///
    /// The payload fits a `u32` long before the whole buffer does: on a 32-bit
    /// target the largest payload a `u32` names passes the length itself and
    /// still exceeds `isize::MAX` once the header is added, so a buffer that
    /// size cannot be allocated and the table is refused here instead.
    pub fn encoded_len(frames: usize) -> Result<usize> {
        encoded_len_of(Self::payload_len(frames)?, isize::MAX as u64)
    }

    /// The payload length a table over `frames` entries has.
    pub fn payload_len(frames: usize) -> Result<u32> {
        let len = frames
            .checked_mul(ENTRY_LEN)
            .and_then(|len| len.checked_add(FOOTER_LEN))
            .ok_or_else(|| Error::SeekTable("too many frames".to_string()))?;
        u32::try_from(len).map_err(|_| Error::SeekTable("too many frames".to_string()))
    }

    /// Refuses a table whose count and entries do not match the frames read.
    pub fn verify(&self, seen: &EntryFingerprint) -> Result<()> {
        if self.entries.len() as u64 != u64::from(seen.count())
            || self.fingerprint()?.digest() != seen.digest()
        {
            return Err(Error::SeekTableMismatch);
        }
        Ok(())
    }

    /// Decodes a whole seek table's bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let invalid = |reason: &str| Error::SeekTable(reason.to_string());
        if bytes.len() < SKIPPABLE_HEADER_LEN + FOOTER_LEN {
            return Err(invalid("too short"));
        }
        let magic = u32::from_le_bytes(bytes[..4].try_into().map_err(|_| invalid("short"))?);
        if magic != SKIPPABLE_MAGIC {
            return Err(invalid("not a skippable frame"));
        }
        let payload_len =
            u32::from_le_bytes(bytes[4..8].try_into().map_err(|_| invalid("short"))?) as usize;
        if payload_len != bytes.len() - SKIPPABLE_HEADER_LEN {
            return Err(invalid("payload length mismatch"));
        }
        let footer = &bytes[bytes.len() - FOOTER_LEN..];
        let magic = u32::from_le_bytes(footer[5..].try_into().map_err(|_| invalid("short"))?);
        if magic != SEEKABLE_MAGIC {
            return Err(invalid("magic mismatch"));
        }
        if footer[4] != DESCRIPTOR {
            return Err(invalid("descriptor byte is not zero"));
        }
        let count =
            u32::from_le_bytes(footer[..4].try_into().map_err(|_| invalid("short"))?) as usize;
        let table = &bytes[SKIPPABLE_HEADER_LEN..bytes.len() - FOOTER_LEN];
        // The count is an untrusted `u32`: its byte length must be checked, not
        // multiplied into a `usize` that overflows on 32-bit targets.
        let counted = count
            .checked_mul(ENTRY_LEN)
            .ok_or_else(|| invalid("entry count mismatch"))?;
        if table.len() != counted {
            return Err(invalid("entry count mismatch"));
        }
        let entries = table
            .as_chunks::<ENTRY_LEN>()
            .0
            .iter()
            .map(|entry| SeekTableEntry {
                compressed: u32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]),
                uncompressed: u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]),
            })
            .collect();
        Ok(Self { entries })
    }

    /// Where frame `frame` starts in the file and in the stream: the compressed
    /// and uncompressed sizes of the frames before it, added up.
    pub fn offsets(&self, frame: usize) -> Result<FrameOffsets> {
        if frame > self.entries.len() {
            return Err(Error::ResumeOutOfRange {
                frame,
                frames: self.entries.len(),
            });
        }
        let before = &self.entries[..frame];
        Ok(FrameOffsets {
            compressed: before.iter().map(|entry| u64::from(entry.compressed)).sum(),
            uncompressed: before
                .iter()
                .map(|entry| u64::from(entry.uncompressed))
                .sum(),
        })
    }

    /// The compressed bytes of frames `frame` on, without the seek table: what a
    /// resume reads.
    ///
    /// The table describes every frame of the file, so a reader started at frame
    /// `frame` cannot weigh it against the frames it sees: it would compare a
    /// three-entry table against the two frames left. A resume therefore reads
    /// the frames only, and the caller keeps the table it sliced with.
    pub fn slice_from<'a>(&self, file: &'a [u8], frame: usize) -> Result<&'a [u8]> {
        let start = self.offsets(frame)?.compressed;
        let end = self.offsets(self.entries.len())?.compressed;
        let start = usize::try_from(start).map_err(|_| Error::SeekTableMismatch)?;
        let end = usize::try_from(end).map_err(|_| Error::SeekTableMismatch)?;
        file.get(start..end).ok_or(Error::SeekTableMismatch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_entry_leaves_the_count_and_digest_as_they_were() {
        // The count cannot name 2^32 entries: the one that would is refused, and
        // it must not reach the hash either, or `count` would exclude an entry
        // the digest includes and `verify` would compare two different streams.
        let mut fingerprint = EntryFingerprint::new();
        fingerprint.count = u32::MAX;
        let entry = SeekTableEntry {
            compressed: 1,
            uncompressed: 2,
        };
        let digest = fingerprint.digest();
        assert!(fingerprint.push(entry).is_err(), "the count is full");
        assert_eq!(fingerprint.count(), u32::MAX, "the count is unchanged");
        assert_eq!(fingerprint.digest(), digest, "the digest is unchanged");
    }

    #[test]
    fn a_table_too_large_for_the_target_is_refused_before_it_is_allocated() {
        // A table's payload can fit a `u32` while the whole buffer does not fit
        // an `isize`: `Vec::with_capacity` would panic, so the full size is
        // weighed first and answered as a refusal. On a 32-bit target a table
        // over 2^28 entries is exactly that case.
        assert_eq!(
            SeekTable::encoded_len(1).expect("one entry"),
            SKIPPABLE_HEADER_LEN + ENTRY_LEN + FOOTER_LEN
        );
        assert_eq!(
            SeekTable::encoded_len(0).expect("no entries"),
            SKIPPABLE_HEADER_LEN + FOOTER_LEN
        );
        // The 32-bit case on any host: a table whose payload fits a `u32` names
        // 2,147,483,649 bytes with its header, one byte past a 32-bit
        // `isize::MAX`, so that target cannot allocate it. The same numbers are
        // representable here, which is why the limit is a parameter.
        let payload = SeekTable::payload_len(268_435_454).expect("a 32-bit payload");
        // 2,147,483,641 bytes of entries and footer, then the 8-byte header:
        // 2,147,483,649, one past the 32-bit `isize::MAX`.
        assert_eq!(payload, 2_147_483_641);
        assert_eq!(
            usize::try_from(payload).expect("fits a usize") + SKIPPABLE_HEADER_LEN,
            2_147_483_649,
            "the header takes it past the 32-bit isize::MAX of 2,147,483,647"
        );
        assert!(
            encoded_len_of(payload, i32::MAX as u64).is_err(),
            "a 32-bit target cannot allocate it"
        );
        // The largest payload a 32-bit target can allocate, and one byte more.
        let largest = i32::MAX as u32 - SKIPPABLE_HEADER_LEN as u32;
        assert_eq!(
            encoded_len_of(largest, i32::MAX as u64).expect("exactly at the limit"),
            i32::MAX as usize,
            "the boundary itself is accepted"
        );
        assert!(
            encoded_len_of(largest + 1, i32::MAX as u64).is_err(),
            "one byte more is refused"
        );
    }
}
