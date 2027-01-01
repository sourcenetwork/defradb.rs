//! The receiver's reader: it walks over a view block's bytes and takes them
//! only in the one form the writer writes (`cbor`). It builds nothing of an
//! output, so checking a received item takes no memory however many values its
//! bytes hold (`defra.view.sync.admission.item_values`,
//! `proofs/lean/ViewItemCheck.lean`).

use std::cmp::Ordering;

use cid::{Cid, Version};

use super::cbor::{key_order, FALSE, FLOAT64, NULL, TRUE};
use super::error::ViewBlockError;
use super::output::{check_depth, MAX_OUTPUT_VALUES};
use crate::block_encode::{ARRAY, BYTES, CID_TAG, MAP, NEGATIVE, TAG, TEXT, UNSIGNED};
use crate::Result;

/// The bytes of a block not read yet.
pub(crate) struct Reader<'block> {
    rest: &'block [u8],
}

impl<'block> Reader<'block> {
    pub(crate) fn new(bytes: &'block [u8]) -> Self {
        Self { rest: bytes }
    }

    fn take(&mut self, len: u64) -> Result<&'block [u8]> {
        let (taken, rest) = usize::try_from(len)
            .ok()
            .and_then(|len| self.rest.split_at_checked(len))
            .ok_or(ViewBlockError::NotCanonical)?;
        self.rest = rest;
        Ok(taken)
    }

    fn first(&self) -> Result<u8> {
        Ok(*self.rest.first().ok_or(ViewBlockError::NotCanonical)?)
    }

    /// An item's head: its major type and its argument, which must be in the
    /// shortest form `block_encode::head` writes.
    fn head(&mut self) -> Result<(u8, u64)> {
        let first = self.first()?;
        self.take(1)?;
        let (major, info) = (first >> 5, first & 0x1f);
        let (len, least) = match info {
            0..24 => return Ok((major, info.into())),
            24 => (1, 24),
            25 => (2, 1 << 8),
            26 => (4, 1 << 16),
            27 => (8, 1 << 32),
            _ => return Err(ViewBlockError::NotCanonical.into()),
        };
        let value = self
            .take(len)?
            .iter()
            .fold(0, |value: u64, byte| value << 8 | u64::from(*byte));
        if value < least {
            return Err(ViewBlockError::NotCanonical.into());
        }
        Ok((major, value))
    }

    /// The argument of the next head, which must be of type `major`.
    fn argument(&mut self, major: u8) -> Result<u64> {
        match self.head()? {
            (found, value) if found == major => Ok(value),
            _ => Err(ViewBlockError::NotCanonical.into()),
        }
    }

    fn text_of(&mut self, len: u64) -> Result<&'block str> {
        std::str::from_utf8(self.take(len)?).map_err(|_| ViewBlockError::NotCanonical.into())
    }

    /// The head of a map of exactly `entries` entries.
    pub(crate) fn map(&mut self, entries: u64) -> Result<()> {
        if self.argument(MAP)? == entries {
            Ok(())
        } else {
            Err(ViewBlockError::NotCanonical.into())
        }
    }

    /// The map key `key`.
    pub(crate) fn key(&mut self, key: &str) -> Result<()> {
        let len = self.argument(TEXT)?;
        if self.text_of(len)? == key {
            Ok(())
        } else {
            Err(ViewBlockError::NotCanonical.into())
        }
    }

    pub(crate) fn uint(&mut self) -> Result<u64> {
        self.argument(UNSIGNED)
    }

    pub(crate) fn bytes(&mut self) -> Result<&'block [u8]> {
        let len = self.argument(BYTES)?;
        self.take(len)
    }

    /// A link to a CIDv1, in the bytes the CID itself writes.
    pub(crate) fn link(&mut self) -> Result<Cid> {
        if self.argument(TAG)? != CID_TAG {
            return Err(ViewBlockError::NotCanonical.into());
        }
        let Some((0, binary)) = self.bytes()?.split_first() else {
            return Err(ViewBlockError::NotCanonical.into());
        };
        let cid = Cid::try_from(binary).map_err(|_| ViewBlockError::NotCanonical)?;
        if cid.version() != Version::V1 {
            return Err(ViewBlockError::CidNotV1(cid).into());
        }
        if cid.to_bytes() != binary {
            return Err(ViewBlockError::NotCanonical.into());
        }
        Ok(cid)
    }

    /// A link, or `None` for a null.
    pub(crate) fn optional_link(&mut self) -> Result<Option<Cid>> {
        if self.first()? == NULL {
            self.take(1)?;
            return Ok(None);
        }
        self.link().map(Some)
    }

    /// An array of links, or `None` when it says it holds more than `limit`,
    /// of which none is read.
    pub(crate) fn links(&mut self, limit: usize) -> Result<Option<Vec<Cid>>> {
        let count = self.argument(ARRAY)?;
        if count > limit as u64 {
            return Ok(None);
        }
        let mut links = Vec::new();
        for _ in 0..count {
            links.push(self.link()?);
        }
        Ok(Some(links))
    }

    /// Walks over an output document: a map of what JSON can carry, nested no
    /// deeper than an output may be and holding no more than
    /// [`MAX_OUTPUT_VALUES`].
    pub(crate) fn output(&mut self) -> Result<()> {
        if self.first()? >> 5 != MAP {
            return Err(ViewBlockError::Field {
                field: "output",
                expected: "a map",
            }
            .into());
        }
        self.value(0, &mut 0)
    }

    /// Walks over one value inside `depth` containers, `values` having been
    /// walked over before it. The depth limit bounds the recursion.
    fn value(&mut self, depth: usize, values: &mut usize) -> Result<()> {
        *values += 1;
        if *values > MAX_OUTPUT_VALUES {
            return Err(ViewBlockError::TooManyValues {
                limit: MAX_OUTPUT_VALUES,
            }
            .into());
        }
        match self.first()? {
            FALSE | TRUE | NULL => return self.take(1).map(|_| ()),
            FLOAT64 => return self.float(),
            _ => {}
        }
        match self.head()? {
            (UNSIGNED, _) => Ok(()),
            (NEGATIVE, value) if i64::try_from(value).is_ok() => Ok(()),
            (NEGATIVE, value) => {
                Err(ViewBlockError::IntegerOutOfRange(-1 - i128::from(value)).into())
            }
            (TEXT, len) => self.text_of(len).map(|_| ()),
            (ARRAY, len) => {
                check_depth(depth + 1)?;
                (0..len).try_for_each(|_| self.value(depth + 1, values))
            }
            (MAP, len) => {
                check_depth(depth + 1)?;
                let mut previous = None;
                for _ in 0..len {
                    let key_len = self.argument(TEXT)?;
                    let key = self.text_of(key_len)?;
                    if previous.is_some_and(|last| key_order(last, key) != Ordering::Less) {
                        return Err(ViewBlockError::NotCanonical.into());
                    }
                    previous = Some(key);
                    self.value(depth + 1, values)?;
                }
                Ok(())
            }
            (BYTES, _) => Err(ViewBlockError::OutputNotJson("a byte string").into()),
            (TAG, CID_TAG) => Err(ViewBlockError::OutputNotJson("a CID link").into()),
            _ => Err(ViewBlockError::NotCanonical.into()),
        }
    }

    /// A 64-bit float the writer writes: finite, and never `-0.0`.
    fn float(&mut self) -> Result<()> {
        self.take(1)?;
        let bits = self
            .take(8)?
            .iter()
            .fold(0, |bits: u64, byte| bits << 8 | u64::from(*byte));
        let float = f64::from_bits(bits);
        if !float.is_finite() {
            return Err(ViewBlockError::NonFiniteFloat(float).into());
        }
        if bits == (-0.0f64).to_bits() {
            return Err(ViewBlockError::NotCanonical.into());
        }
        Ok(())
    }

    /// Checks that nothing follows what was read.
    pub(crate) fn end(&self) -> Result<()> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(ViewBlockError::NotCanonical.into())
        }
    }
}
