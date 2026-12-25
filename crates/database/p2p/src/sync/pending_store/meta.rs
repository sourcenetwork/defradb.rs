//! The stamp and slot of a stored quarantine record, read without building it.
//!
//! Retention and eviction read every record's stamp, and a victim's slot, on
//! each scan. A record carries the whole pending record and a free-form
//! reason; decoding it, or skipping its fields through serde, copies them. This
//! walks the CBOR item headers instead: the two fields are read in place and
//! every other entry is passed over by its length, so a read allocates nothing.

/// The parts of a stored quarantine record that retention and eviction read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct QuarantineMeta {
    pub(super) quarantined_at_unix_secs: u64,
    pub(super) slot: Option<u64>,
}

/// How deep the skipped entries may nest; the record nests a few levels.
const DEPTH: u8 = 32;

const UINT: u8 = 0;
const BYTES: u8 = 2;
const TEXT: u8 = 3;
const ARRAY: u8 = 4;
const MAP: u8 = 5;
const TAG: u8 = 6;
const SIMPLE: u8 = 7;
const NULL: u8 = 0xf6;
const UNDEFINED: u8 = 0xf7;
const BREAK: u8 = 0xff;

/// Reads the stamp and slot of `value`, the CBOR map a quarantine record
/// encodes to. `None` when `value` is no such map, holds no stamp, or carries
/// trailing bytes, as a full decode would refuse it.
pub(super) fn quarantine_meta(value: &[u8]) -> Option<QuarantineMeta> {
    let mut reader = Reader {
        bytes: value,
        at: 0,
    };
    let (major, entries) = reader.head()?;
    if major != MAP {
        return None;
    }
    let (mut stamp, mut slot) = (None, None);
    let mut read = 0u64;
    loop {
        match entries {
            Some(entries) if read == entries => break,
            None if reader.at_break()? => break,
            _ => read += 1,
        }
        let name = reader.text()?;
        match name {
            b"quarantined_at_unix_secs" => stamp = Some(reader.uint()?),
            b"slot" => slot = reader.optional_uint()?,
            _ => reader.skip(DEPTH)?,
        }
    }
    (reader.at == value.len()).then_some(())?;
    Some(QuarantineMeta {
        quarantined_at_unix_secs: stamp?,
        slot,
    })
}

/// Read the provider without copying the payload or a quarantine reason.
pub(super) fn record_source(value: &[u8], evidence: bool) -> Option<&str> {
    let mut reader = Reader {
        bytes: value,
        at: 0,
    };
    if evidence {
        reader.field(b"record")?;
    }
    reader.field(b"source_peer")?;
    std::str::from_utf8(reader.text()?).ok()
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    /// Leave the cursor on the requested map value.
    fn field(&mut self, name: &[u8]) -> Option<()> {
        let (major, entries) = self.head()?;
        if major != MAP {
            return None;
        }
        let mut read = 0;
        while entries.is_none_or(|len| read < len) {
            if self.text()? == name {
                return Some(());
            }
            self.skip(DEPTH)?;
            read += 1;
        }
        None
    }

    fn byte(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(byte)
    }

    fn take(&mut self, len: u64) -> Option<&'a [u8]> {
        let end = self.at.checked_add(usize::try_from(len).ok()?)?;
        let taken = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(taken)
    }

    fn be(&mut self, len: u64) -> Option<u64> {
        Some(
            self.take(len)?
                .iter()
                .fold(0, |value, byte| value << 8 | u64::from(*byte)),
        )
    }

    /// An item's major type and argument; `None` for an indefinite length.
    fn head(&mut self) -> Option<(u8, Option<u64>)> {
        let initial = self.byte()?;
        let info = initial & 0x1f;
        let argument = match info {
            0..=23 => Some(u64::from(info)),
            24 => Some(self.be(1)?),
            25 => Some(self.be(2)?),
            26 => Some(self.be(4)?),
            27 => Some(self.be(8)?),
            31 => None,
            _ => return None,
        };
        Some((initial >> 5, argument))
    }

    /// Consumes the break that ends an indefinite item, if it is next.
    fn at_break(&mut self) -> Option<bool> {
        let next = *self.bytes.get(self.at)?;
        self.at += usize::from(next == BREAK);
        Some(next == BREAK)
    }

    fn text(&mut self) -> Option<&'a [u8]> {
        match self.head()? {
            (TEXT, Some(len)) => self.take(len),
            _ => None,
        }
    }

    fn uint(&mut self) -> Option<u64> {
        match self.head()? {
            (UINT, Some(value)) => Some(value),
            _ => None,
        }
    }

    fn optional_uint(&mut self) -> Option<Option<u64>> {
        match self.bytes.get(self.at)? {
            &NULL | &UNDEFINED => {
                self.at += 1;
                Some(None)
            }
            _ => self.uint().map(Some),
        }
    }

    /// Passes over one item, whatever it holds, by its headers alone. Every
    /// item takes at least a byte, so a forged count ends at the input's end.
    fn skip(&mut self, depth: u8) -> Option<()> {
        let depth = depth.checked_sub(1)?;
        match self.head()? {
            (UINT | 1 | SIMPLE, Some(_)) => Some(()),
            (BYTES | TEXT, Some(len)) => self.take(len).map(drop),
            (major @ (BYTES | TEXT), None) => {
                while !self.at_break()? {
                    match self.head()? {
                        (chunk, Some(len)) if chunk == major => self.take(len)?,
                        _ => return None,
                    };
                }
                Some(())
            }
            (ARRAY, Some(items)) => (0..items).try_for_each(|_| self.skip(depth)),
            (MAP, Some(entries)) => (0..entries).try_for_each(|_| {
                self.skip(depth)?;
                self.skip(depth)
            }),
            (major @ (ARRAY | MAP), None) => {
                while !self.at_break()? {
                    self.skip(depth)?;
                    if major == MAP {
                        self.skip(depth)?;
                    }
                }
                Some(())
            }
            (TAG, Some(_)) => self.skip(depth),
            _ => None,
        }
    }
}
