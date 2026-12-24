//! A Single view's build written as view blocks (Block model and Local group
//! state in #3647): for each source document with output, its view items, a
//! group header and a one-leaf member tree, and the group head key `h/vh/`
//! of the generation the build fills.
//!
//! The build also writes the generation's cache rows, which queries read
//! until reads move to position keys. A source document whose composite
//! block, or a block of a field the view reads, is encrypted is skipped:
//! it has no output and is no group's member (`defra.view.encrypted_skip`).

mod group;
mod member;
mod page;
mod reads;
mod sources;

pub use group::{GroupVersion, SourceGroup};
pub use member::MemberTree;
pub use page::{single_pages, write_single_page};
pub use reads::read_fields;
pub use sources::{source_groups, MemberHeads, SourceRead};
