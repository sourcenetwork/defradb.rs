//! A peer that is not a defra node: it builds a commit from the production
//! block types and pushes it to a real node over pinc.

pub mod blocks;
pub mod peer;
pub mod stalling_peer;
pub mod view_peer;
