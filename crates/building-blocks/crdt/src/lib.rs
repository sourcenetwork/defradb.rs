//! CRDT (Conflict-free Replicated Data Types) for DefraDB fields.
//!
//! - [`field`]: one [`FieldCrdt`] per CRDT type, the single place that says
//!   what a write, a block and a merge do to a field of that type.
//! - [`fugue`]: the Fugue sequence the Text type replays its history with.
//! - [`stored`]: the local document value, whose parts each hold one field's
//!   CRDT state and merge through its type.

pub mod deferred_index;
mod error;
pub mod field;
pub mod fugue;
pub mod stored;

pub use deferred_index::deferred_index;
pub use error::{Error, Result};
pub use field::{
    history_op, CausalBlock, CausalCrdt, CrdtRef, Crdts, DeltaParts, FieldCrdt, FieldCrdtError,
    FieldWrite, JsonField, MergeResult, PartCrdts, Registration, RegistryError, SetField,
    TaggedBlock, TaggedCrdt,
};
