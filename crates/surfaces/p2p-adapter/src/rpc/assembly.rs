//! Puts an answer sent in pieces back together, up to a bound the caller sets:
//! the peer says nothing of how long the answer will be, so without one a peer
//! could make its caller hold as much as it likes. The bound is applied here,
//! for calls, client-signing results and subscription items alike.

/// The most bytes a caller holds of one answer sent in pieces unless it sets
/// another bound.
pub const DEFAULT_MAX_ANSWER: usize = 1 << 30;

/// An answer that went past the bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("answer is larger than max_answer: {bound} bytes")]
pub(crate) struct TooLong {
    pub(crate) bound: usize,
}

/// The pieces of one answer that arrived.
pub(crate) struct Pieces {
    bytes: Vec<u8>,
    bound: usize,
}

impl TooLong {
    /// Refuses an answer of `len` bytes, in one frame or in all its pieces,
    /// when it passes `bound`.
    pub(crate) fn past(bound: usize, len: usize) -> Result<(), Self> {
        match len > bound {
            true => Err(Self { bound }),
            false => Ok(()),
        }
    }
}

impl Pieces {
    pub(crate) fn new(bound: usize) -> Self {
        Self {
            bytes: Vec::new(),
            bound,
        }
    }

    /// Keeps the next piece, or refuses it, and everything after it, once the
    /// answer would pass the bound. Nothing of a refused piece is kept.
    pub(crate) fn push(&mut self, piece: &[u8]) -> Result<(), TooLong> {
        // What is kept never passes the bound, so this cannot underflow, and
        // a bound near `usize::MAX` cannot overflow a sum.
        TooLong::past(self.bound - self.bytes.len(), piece.len())
            .map_err(|_| TooLong { bound: self.bound })?;
        self.bytes.extend_from_slice(piece);
        Ok(())
    }

    /// The whole answer.
    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.message_size.answer")]
    fn pieces_are_kept_up_to_the_bound_and_the_piece_past_it_is_refused_and_not_kept() {
        let mut pieces = Pieces::new(5);
        pieces.push(b"abc").unwrap();
        pieces.push(b"de").unwrap();
        let refused = pieces.push(b"f").unwrap_err();
        assert_eq!(
            refused.to_string(),
            "answer is larger than max_answer: 5 bytes"
        );
        assert_eq!(pieces.into_bytes(), b"abcde");
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.message_size.answer")]
    fn a_bound_near_the_largest_size_is_no_overflow_and_a_frame_is_held_to_it() {
        let mut pieces = Pieces::new(usize::MAX);
        pieces.push(b"abc").unwrap();
        pieces.push(b"de").unwrap();
        assert_eq!(pieces.into_bytes(), b"abcde");
        assert_eq!(TooLong::past(5, 5), Ok(()));
        assert_eq!(TooLong::past(5, 6), Err(TooLong { bound: 5 }));
    }
}
