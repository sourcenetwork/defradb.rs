//! Materialized view refresh selection.
#[path = "../common/mod.rs"]
mod common;

mod generation_scope;
mod live_until_built;
mod ops;
mod positions;
mod pull;
mod push_gate;
mod pushed_admission;
mod single_blocks;
mod staged_drop;
mod stored_select;
mod switch_ends;
mod view_tree;
