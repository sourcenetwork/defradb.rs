//! The canonical DAG-CBOR writer view blocks share, and the field readers
//! their decoders use.
//!
//! Written by hand, as document blocks are (`block_encode`), so a value the
//! block cannot hold (an integer outside `u64` and `i64`, a CIDv0) is refused
//! by name. The bytes are the ones `serde_ipld_dagcbor` writes, `-0.0`
//! written as `0.0` included: its decoder refuses a negative zero.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use cid::{Cid, Version};
use ipld_core::ipld::Ipld;

use super::error::ViewBlockError;
use crate::block_encode::{self, Sink, ARRAY, MAP, NEGATIVE, UNSIGNED};
use crate::Result;

pub(crate) const FALSE: u8 = 0xf4;
pub(crate) const TRUE: u8 = 0xf5;
pub(crate) const NULL: u8 = 0xf6;
pub(crate) const FLOAT64: u8 = 0xfb;

/// DAG-CBOR's map key order: a shorter key first, then bytewise.
pub(crate) fn key_order(a: &str, b: &str) -> Ordering {
    a.len()
        .cmp(&b.len())
        .then_with(|| a.as_bytes().cmp(b.as_bytes()))
}

pub(crate) fn uint(out: &mut Vec<u8>, value: u64) {
    block_encode::head(out, UNSIGNED, value);
}

pub(crate) fn text(out: &mut Vec<u8>, value: &str) {
    block_encode::text(out, value);
}

pub(crate) fn bytes(out: &mut Vec<u8>, value: &[u8]) {
    block_encode::bytes(out, value);
}

pub(crate) fn map_head(out: &mut Vec<u8>, entries: usize) {
    block_encode::head(out, MAP, entries as u64);
}

pub(crate) fn array_head(out: &mut Vec<u8>, items: usize) {
    block_encode::head(out, ARRAY, items as u64);
}

pub(crate) fn null(out: &mut Vec<u8>) {
    out.put(&[NULL]);
}

/// A link: tag 42 over a zero byte and the CID's binary bytes. Only a CIDv1.
pub(crate) fn link(out: &mut Vec<u8>, cid: &Cid) -> Result<()> {
    if cid.version() != Version::V1 {
        return Err(ViewBlockError::CidNotV1(*cid).into());
    }
    block_encode::cid(out, cid)
}

/// Any value, every map in it with its keys in canonical order.
pub(crate) fn value(out: &mut Vec<u8>, value: &Ipld) -> Result<()> {
    match value {
        Ipld::Null => null(out),
        Ipld::Bool(flag) => out.put(&[if *flag { TRUE } else { FALSE }]),
        Ipld::Integer(int) => integer(out, *int)?,
        Ipld::Float(float) => {
            if !float.is_finite() {
                return Err(ViewBlockError::NonFiniteFloat(*float).into());
            }
            let float = if *float == 0.0 { 0.0 } else { *float };
            out.put(&[FLOAT64]);
            out.put(&float.to_bits().to_be_bytes());
        }
        Ipld::String(string) => text(out, string),
        Ipld::Bytes(data) => bytes(out, data),
        Ipld::List(items) => {
            array_head(out, items.len());
            for item in items {
                self::value(out, item)?;
            }
        }
        Ipld::Map(entries) => map(out, entries)?,
        Ipld::Link(cid) => link(out, cid)?,
    }
    Ok(())
}

pub(crate) fn map(out: &mut Vec<u8>, entries: &BTreeMap<String, Ipld>) -> Result<()> {
    let mut sorted: Vec<(&String, &Ipld)> = entries.iter().collect();
    sorted.sort_by(|a, b| key_order(a.0, b.0));
    map_head(out, sorted.len());
    for (key, entry) in sorted {
        text(out, key);
        value(out, entry)?;
    }
    Ok(())
}

/// An integer of `u64` or `i64`, the integers a view block holds.
fn integer(out: &mut Vec<u8>, int: i128) -> Result<()> {
    if let Ok(unsigned) = u64::try_from(int) {
        uint(out, unsigned);
        return Ok(());
    }
    let signed = i64::try_from(int).map_err(|_| ViewBlockError::IntegerOutOfRange(int))?;
    block_encode::head(out, NEGATIVE, (-1 - signed) as u64);
    Ok(())
}

/// Checks a decoded value holds only what a view block may: integers of
/// `u64` or `i64`, finite floats and CIDv1 links, at any depth.
pub(crate) fn check_value(value: &Ipld) -> Result<()> {
    match value {
        Ipld::Integer(int) if u64::try_from(*int).is_err() && i64::try_from(*int).is_err() => {
            Err(ViewBlockError::IntegerOutOfRange(*int).into())
        }
        Ipld::Float(float) if !float.is_finite() => {
            Err(ViewBlockError::NonFiniteFloat(*float).into())
        }
        Ipld::Link(cid) if cid.version() != Version::V1 => {
            Err(ViewBlockError::CidNotV1(*cid).into())
        }
        Ipld::List(items) => items.iter().try_for_each(check_value),
        Ipld::Map(entries) => entries.values().try_for_each(check_value),
        _ => Ok(()),
    }
}

/// The fields of a decoded block, read by key.
pub(crate) struct Fields {
    entries: BTreeMap<String, Ipld>,
}

impl Fields {
    /// Decodes `bytes` as one DAG-CBOR map, the whole of them.
    pub(crate) fn decode(bytes: &[u8], block: &'static str) -> Result<Self> {
        let decoded: Ipld = serde_ipld_dagcbor::from_slice(bytes).map_err(ViewBlockError::from)?;
        match decoded {
            Ipld::Map(entries) => Ok(Self { entries }),
            _ => Err(ViewBlockError::NotAMap { block }.into()),
        }
    }

    fn take(&mut self, field: &'static str, expected: &'static str) -> Result<Ipld> {
        self.entries
            .remove(field)
            .ok_or_else(|| ViewBlockError::Field { field, expected }.into())
    }

    pub(crate) fn uint(&mut self, field: &'static str) -> Result<u64> {
        const EXPECTED: &str = "an unsigned integer";
        match self.take(field, EXPECTED)? {
            Ipld::Integer(int) => u64::try_from(int).map_err(|_| {
                ViewBlockError::Field {
                    field,
                    expected: EXPECTED,
                }
                .into()
            }),
            _ => Err(ViewBlockError::Field {
                field,
                expected: EXPECTED,
            }
            .into()),
        }
    }

    pub(crate) fn bytes(&mut self, field: &'static str) -> Result<Vec<u8>> {
        const EXPECTED: &str = "a byte string";
        match self.take(field, EXPECTED)? {
            Ipld::Bytes(data) => Ok(data),
            _ => Err(ViewBlockError::Field {
                field,
                expected: EXPECTED,
            }
            .into()),
        }
    }

    pub(crate) fn cid(&mut self, field: &'static str) -> Result<Cid> {
        const EXPECTED: &str = "a CIDv1";
        match self.take(field, EXPECTED)? {
            Ipld::Link(cid) => checked_link(cid),
            _ => Err(ViewBlockError::Field {
                field,
                expected: EXPECTED,
            }
            .into()),
        }
    }

    pub(crate) fn optional_cid(&mut self, field: &'static str) -> Result<Option<Cid>> {
        const EXPECTED: &str = "a CIDv1 or null";
        match self.take(field, EXPECTED)? {
            Ipld::Null => Ok(None),
            Ipld::Link(cid) => checked_link(cid).map(Some),
            _ => Err(ViewBlockError::Field {
                field,
                expected: EXPECTED,
            }
            .into()),
        }
    }

    pub(crate) fn cids(&mut self, field: &'static str) -> Result<Vec<Cid>> {
        const EXPECTED: &str = "an array of CIDv1s";
        let wrong = || {
            ViewBlockError::Field {
                field,
                expected: EXPECTED,
            }
            .into()
        };
        match self.take(field, EXPECTED)? {
            Ipld::List(items) => items
                .into_iter()
                .map(|item| match item {
                    Ipld::Link(cid) => checked_link(cid),
                    _ => Err(wrong()),
                })
                .collect(),
            _ => Err(wrong()),
        }
    }

    pub(crate) fn map(&mut self, field: &'static str) -> Result<BTreeMap<String, Ipld>> {
        const EXPECTED: &str = "a map";
        match self.take(field, EXPECTED)? {
            Ipld::Map(entries) => {
                entries.values().try_for_each(check_value)?;
                Ok(entries)
            }
            _ => Err(ViewBlockError::Field {
                field,
                expected: EXPECTED,
            }
            .into()),
        }
    }
}

fn checked_link(cid: Cid) -> Result<Cid> {
    if cid.version() == Version::V1 {
        Ok(cid)
    } else {
        Err(ViewBlockError::CidNotV1(cid).into())
    }
}
