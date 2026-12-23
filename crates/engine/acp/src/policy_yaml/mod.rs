//! The zanzibar policy the permission engine reads over the tuple view,
//! built from a document policy that acp.rs read ([`crate::policy_text`]),
//! and the Go-style policy ID it carries until the view's evaluation moves
//! to acp.rs.

mod build;

pub use build::{build_policy, generate_policy_id};
