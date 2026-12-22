//! A document's blocks judged against the relationship log
//! (`design/04-documents.md`).
//!
//! A block pins heads of the log; its pinned view is those heads and their
//! causal past. It is refused when its pin holds less than a parent's, when
//! its author is neither a writer nor (in a document whose create is final)
//! a finalizer in its own pinned view, or when it deletes and its author is
//! not the document's owner. It waits while a pinned operation or a parent
//! is not held; a refused parent is held, as a refused operation is, so a
//! block on it is judged on its own merits. Otherwise it is stored, and is
//! valid or void:
//!
//! - a **stamp** is a block whose author is a finalizer in its pinned view,
//!   in a document whose create is final. It stands on that view alone, and
//!   **vouches** for every block beneath it whose author that view accepts
//!   as a writer. Nothing that arrives later makes it stop counting, so a
//!   revoked finalizer who stamps from a view before its revocation still
//!   finalizes: an accepted caveat;
//! - a stamp's own data is valid when its author is also a writer there;
//! - other data is valid when a counting stamp vouches for it, or when its
//!   author is a writer in the whole log and in its pinned view counting only
//!   what is valid in the whole log.
//!
//! Nothing is valid in a document whose create is void, and a document whose
//! create is tentative has no stamps. A verdict is a function of the
//! operations and blocks given: it changes as either grows.

mod block;
mod judge;
mod standing;

pub use block::{DocBlock, Document, DocumentJudgement, Outcome, Refusal, Verdict, Wait};
pub(crate) use judge::{holds_in_pin, holds_in_whole, judge};
