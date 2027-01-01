//! A Single view's build written as view blocks (Block model and Local group
//! state in #3647): for each source document with output, its view items, a
//! group header and a one-leaf member tree, the group head key `h/vh/` of
//! the generation the build fills, and the position keys `d/vi/` its reads
//! come from (Output order in #3647).
//!
//! A Single view writes no cache rows. A source document whose composite
//! block, or a block of any of its fields, is encrypted is skipped: it has no
//! output and is no group's member (`defra.view.encrypted_skip`).

mod group;
mod member;
mod page;
mod reads;
mod sources;
mod split;
mod winner;

pub use group::{GroupVersion, SourceGroup};
pub use member::MemberTree;
pub use page::{single_pages, write_single_page};
pub use reads::read_fields;
pub use sources::{source_groups, MemberHeads, SourceRead};
pub use split::split_groups;
pub use winner::{
    choose_head, competing, entry_count, equivalent_heads, named_heads, read_served, serve_winner,
    Head, Served,
};
