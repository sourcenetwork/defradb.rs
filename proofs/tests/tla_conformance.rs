//! TLA axis: drive the real release binary through each family's witnessing
//! scenario and assert the modeled invariant holds against the artifact.
//!
//! Each behavioral check is a submodule under `behavioral/`, bound to a registry
//! Property (`conformance::registry::properties`). Order-preserving encoding is
//! intentionally absent here — a plain ordered query may sort in memory rather
//! than exercise the index key encoding, so it is marked `Boundary` in the
//! registry (the byte table is verified against Lean statically instead).

#[path = "support.rs"]
mod support;

#[path = "behavioral/cid.rs"]
mod cid;

#[path = "behavioral/acp.rs"]
mod acp;

#[path = "behavioral/deferred_acp.rs"]
mod deferred_acp;

#[path = "behavioral/index.rs"]
mod index;

#[path = "behavioral/nac.rs"]
mod nac;

#[path = "behavioral/nac_lifecycle.rs"]
mod nac_lifecycle;

#[path = "behavioral/ssi.rs"]
mod ssi;

#[path = "behavioral/truncate_filter_input.rs"]
mod truncate_filter_input;

#[path = "behavioral/unique_isolation.rs"]
mod unique_isolation;
