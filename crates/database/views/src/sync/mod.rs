//! Pulling a view's output (`defra.view.sync.pull`, `defra.view.sync.admission`,
//! `proofs/tla/ViewPull.tla`): the answer a node gives, the versions a pull
//! assembles from the entries of the peer's view-level tree that differ from
//! this node's, the headers it fetches to compare them with the heads this
//! node holds, and their admission into the generations of their definition
//! that take other nodes' versions.
//!
//! The data path only: `p2p-adapter` carries the messages and runs the walk
//! at the network edge, and calls in here, on a database worker, for the
//! reads and the admission transaction.

mod admit;
mod ancestry;
mod answer;
mod arrival;
mod maintained;
mod pushed;
mod received;
mod refusal;
mod target;

pub use admit::{admit_versions, Admitted};
pub use ancestry::{missing_ancestors, Found, Headers};
pub use answer::{pull_answer, served_blocks, PullAnswer};
pub use arrival::{Arrival, Verdict};
pub use maintained::{maintained_here, taking_generations};
pub use pushed::{check_pushed, PushedBlocks, PushedVersion};
pub use received::{check_ancestor, Assembly, ReceivedVersion};
pub use refusal::Refusal;
pub use target::{pull_target, PullTarget};
