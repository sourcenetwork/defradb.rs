//! Work a write owes, done in the background after it commits.
//!
//! A write notes the work in its own transaction with a blind append to the
//! target's log, so the note never conflicts and lands or aborts with the
//! write. One task does the work in bounded pages: at open, after each commit
//! that asks for it, on a sweep, and when a failing target's backoff is due
//! (`proofs/tla/OwedWork.tla`). Each page is planned on a snapshot, prepared
//! outside any transaction, then applied in one (`proofs/tla/OwedPage.tla`).
//! Kinds whose pages wait on the network run in lanes of their own, one per
//! target, each with its own requests and status, so a slow remote holds up
//! neither local work nor another target (`proofs/tla/OwedLanes.tla`).
//! A kind of work plugs in by implementing `Kind`.

mod backoff;
mod crowd;
mod drive;
mod error;
mod health;
mod kind;
mod lanes;
mod log;
mod note;
mod page;
mod pass;
mod requests;
mod size;
mod start;
mod status;
mod target;
mod task;
mod timer;
#[cfg(not(target_arch = "wasm32"))]
mod tree_reclaim;
mod turn;

pub use error::{Error, Result};
pub use requests::Requests;
pub use status::{KindStatus, Status};
pub use target::Target;
pub use timer::Timer;

pub(crate) use drive::{Drive, Driven};
pub(crate) use kind::{Kind, Page, Planned, Worked};
pub(crate) use lanes::Crowd;
pub(crate) use log::{first_page, item_bytes, position, waiting};
pub(crate) use note::{ask, owe, Asks};
pub(crate) use page::run_page;
pub(crate) use size::PageSize;
pub(crate) use status::{Board, Failing};
pub(crate) use turn::drain_all;
pub(crate) use turn::turn;
pub(crate) use turn::{Progress, TurnReport};

#[cfg(target_arch = "wasm32")]
pub use timer::PageSleep;
#[cfg(target_arch = "wasm32")]
pub(crate) use timer::PageTimer;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use timer::PoolTimer;

/// What every handle of a database shares about owed work: the targets
/// asked to drain, and what the drain task last published.
#[derive(Clone, Default)]
pub struct Owed {
    pub(crate) requests: Requests,
    pub(crate) board: Board,
}

impl Owed {
    /// How each kind of owed work stands now.
    pub fn status(&self) -> Status {
        let mut tally = status::Tally::default();
        tally.add(self);
        tally.status()
    }

    /// What the last tries of `target` left failing.
    pub(crate) fn failing(&self, target: Target) -> Failing {
        status::failing(&self.board, target)
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
