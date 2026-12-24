//! Minimal, storage-independent Access Control Policy (ACP) read contract.
//!
//! Separates query-time read authorization (plan classification + batched LSB-first
//! `u64` bitmask evaluation) from storage, replication, outbox, and administrative
//! concerns so any ACP backend (local Zanzibar, Vera, ACP 1.5 `relationship-log`,
//! or future ACP 2.0 Cedar ABAC) can plug cleanly into vectorized query engines
//! like `sagax`.

pub mod bitmask;
pub mod error;
pub mod identity;
pub mod permission;
pub mod session;

pub use bitmask::{clear_mask, get_bit, set_all_bits, set_bit, words_for};
pub use error::{ReadAccessError, ReadAccessResult};
pub use identity::Identity;
pub use permission::DocumentPermission;
pub use session::{
    AccessCandidate, AccessPlan, AllowAllSession, DenseShortIdMask, DenyAllSession,
    ReadAccessScope, ReadAccessSession, ShortIdMask,
};
