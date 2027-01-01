//! Pulling a view's output (`defra.view.sync.pull`, `defra.view.sync.admission`,
//! `proofs/tla/ViewPull.tla`, `proofs/tla/ViewPush.tla`): the answer a node gives, the versions a pull
//! assembles from the entries of the peer's view-level tree that differ from
//! this node's, the headers it fetches to compare them with the heads this
//! node holds, and their admission into the generations of their definition
//! that take other nodes' versions; and the staging of a version pushed with
//! its header alone until its items are fetched, and the pages a node
//! answers that fetch with.
//!
//! The data path only: `p2p-adapter` carries the messages and runs the walk
//! at the network edge, and calls in here, on a database worker, for the
//! reads and the admission transaction.

mod admit;
mod ancestry;
mod answer;
mod arrival;
mod group_page;
mod maintained;
mod pushed;
mod received;
mod refusal;
mod staging;
mod target;

pub use admit::{admit_staged, admit_versions, held_everywhere, Admitted};
pub use ancestry::{missing_ancestors, Found, Headers};
pub use answer::{pull_answer, served_blocks, OtherBlock, PullAnswer};
pub use arrival::{Arrival, Verdict};
pub use group_page::{group_page, GroupPage};
pub use maintained::{maintained_here, taking_generations};
pub use pushed::{check_pushed, version_blocks, PushedBlocks, PushedVersion, WrittenVersion};
pub use received::{check_ancestor, Assembly, ReceivedVersion};
pub use refusal::Refusal;
pub use staging::{
    begin_drop, check_staged_page, drop_page, record_staged_items, stage_version, staged_count,
    staged_markers, staged_sender, staged_version, Staged, StagedItem, StagedMarker,
};
pub use target::{pull_target, PullTarget};
