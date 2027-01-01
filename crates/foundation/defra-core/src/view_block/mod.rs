//! View blocks: the view item and the input group header, as canonical
//! DAG-CBOR named by a CIDv1 (codec `0x71`, SHA-256), with the grouping ID
//! derived from a header and the receiver's checks.

mod canonical;
mod cbor;
mod error;
mod grouping;
mod header;
mod item;
mod leaf;
mod output;

#[cfg(test)]
mod tests;

pub use error::ViewBlockError;
pub use grouping::{DocIdBytes, GroupKey, GroupKind, GroupShape, GroupingId};
pub use header::{check_parents, sort_parents, GroupHeader};
pub use item::{ItemPlace, ViewItem};
pub use leaf::{member_entry, ReadHeads};
pub use output::{check_output_depth, OutputDocument, MAX_OUTPUT_DEPTH, MAX_OUTPUT_VALUES};
