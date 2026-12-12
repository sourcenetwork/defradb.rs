//! Reading a block backup with no node: `defradb backup verify` and
//! `defradb backup inspect`. Both are fed the file's bytes by their caller,
//! which owns the I/O.

mod inspect;
mod verify;

pub use inspect::{InspectedCollection, Inspection, Inspector};
pub use verify::{Verifier, VerifyFile};

/// How many of `len` waiting bytes to feed a reader with `room` left. No room
/// once drained means a frame larger than the reader's bound, so everything
/// goes, for the reader to refuse.
pub(super) fn take(room: usize, len: usize) -> usize {
    if room == 0 {
        len
    } else {
        room.min(len)
    }
}
