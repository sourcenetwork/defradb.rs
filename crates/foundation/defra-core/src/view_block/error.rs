//! Why a view block was refused or could not be written.

use std::convert::Infallible;

use thiserror::Error;

/// Why a view block is invalid, or why a value cannot be one.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ViewBlockError {
    #[error("view block is not DAG-CBOR: {0}")]
    Decode(#[from] serde_ipld_dagcbor::DecodeError<Infallible>),

    #[error("view block field `{field}` is missing or not {expected}")]
    Field {
        field: &'static str,
        expected: &'static str,
    },

    #[error("view block is not a {block}: not a DAG-CBOR map")]
    NotAMap { block: &'static str },

    #[error("view block is not the canonical encoding of what it holds")]
    NotCanonical,

    #[error("group header names a parent more than once")]
    ParentsRepeated,

    #[error("group header's parents are not sorted by their binary CID bytes")]
    ParentsUnsorted,

    #[error("group header names more than {limit} parents")]
    TooManyParents { limit: usize },

    #[error("group header names a parent that no group header has: {0}")]
    ParentNotAHeader(cid::Cid),

    #[error("integer {0} is outside the 64-bit range a view block holds")]
    IntegerOutOfRange(i128),

    #[error("float {0} is not finite; DAG-CBOR has no NaN or infinity")]
    NonFiniteFloat(f64),

    #[error("CID {0} is not a CIDv1")]
    CidNotV1(cid::Cid),

    #[error("view output is not a JSON object")]
    OutputNotObject,

    #[error("view output nests {depth} levels; maximum is {limit}")]
    OutputTooDeep { depth: usize, limit: usize },

    #[error("view output holds more than {limit} values")]
    TooManyValues { limit: usize },

    #[error("view output holds {0}, which JSON cannot carry")]
    OutputNotJson(&'static str),

    #[error("group header kind {kind} is not this view's kind {expected}")]
    WrongKind { kind: u64, expected: u8 },

    #[error("group header key of {len} bytes does not have the form of kind {kind}")]
    WrongKeyShape { kind: u8, len: usize },

    #[error("group header kind {0} names no kind of group")]
    UnknownKind(u64),

    #[error("group header names {count} outputs; a version holds at most {limit}")]
    TooManyOutputs { count: u64, limit: u64 },

    #[error("view item belongs to group header {item}, not {header}")]
    ItemGroupMismatch { item: cid::Cid, header: cid::Cid },

    #[error("view item names view definition {item}, its header {header}")]
    ItemViewMismatch { item: cid::Cid, header: cid::Cid },

    #[error("view item index {index} is not below its header's output count {count}")]
    ItemIndexOutOfRange { index: u64, count: u64 },
}
