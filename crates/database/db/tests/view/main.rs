//! Materialized view refresh selection.
#[path = "../common/mod.rs"]
mod common;

mod generation_scope;
mod ops;
mod positions;
mod pull;
mod push_gate;
mod single_blocks;
mod staged_drop;
mod switch_ends;
mod view_tree;
