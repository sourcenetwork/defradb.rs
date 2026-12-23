//! A link's byte stream cut into frames: a two-byte length, high byte first,
//! then that many bytes.
//!
//! A radio channel such as a Bluetooth L2CAP channel hands its bytes over in
//! whatever pieces it likes, so the receiving side reassembles frames from
//! them. A length of zero is a broken stream. The laws (round trip, pieces
//! cut anywhere decode the same, at most one frame waits) are proved in
//! `proofs/lean/ProximityLink.lean`.

use thiserror::Error;

/// The largest frame body: what two bytes count.
pub const MAX_FRAME: usize = u16::MAX as usize;

/// What breaks a link's byte stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FrameError {
    /// A frame said its length is zero.
    #[error("a local link frame has length zero")]
    ZeroLength,
    /// A body longer than a frame can count was given to encode.
    #[error("a local link frame body of {0} bytes is longer than {MAX_FRAME}")]
    TooLong(usize),
}

/// `body` behind its two-byte length.
pub fn encode_frame(body: &[u8]) -> Result<Vec<u8>, FrameError> {
    if body.is_empty() {
        return Err(FrameError::ZeroLength);
    }
    let len = u16::try_from(body.len()).map_err(|_| FrameError::TooLong(body.len()))?;
    let mut framed = Vec::with_capacity(2 + body.len());
    framed.extend_from_slice(&len.to_be_bytes());
    framed.extend_from_slice(body);
    Ok(framed)
}

/// Reassembles frames from the pieces a link delivers.
#[derive(Debug, Default)]
pub struct Deframer {
    waiting: Vec<u8>,
}

/// Takes each whole frame body a [`Deframer`] cuts.
pub trait FrameSink: FnMut(&[u8]) {}

impl<F> FrameSink for F where F: FnMut(&[u8]) {}

impl Deframer {
    /// Add `bytes` and hand each whole frame body to `frame`. A zero length
    /// fails the stream; the deframer is not used again after that.
    pub fn push<F>(&mut self, bytes: &[u8], mut frame: F) -> Result<(), FrameError>
    where
        F: FrameSink,
    {
        self.waiting.extend_from_slice(bytes);
        let mut start = 0;
        while let Some(head) = self.waiting.get(start..start + 2) {
            let len = usize::from(u16::from_be_bytes([head[0], head[1]]));
            if len == 0 {
                return Err(FrameError::ZeroLength);
            }
            let Some(body) = self.waiting.get(start + 2..start + 2 + len) else {
                break;
            };
            frame(body);
            start += 2 + len;
        }
        self.waiting.drain(..start);
        Ok(())
    }

    /// Bytes held for a frame not yet whole.
    #[cfg(test)]
    fn waiting(&self) -> usize {
        self.waiting.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_all(deframer: &mut Deframer, bytes: &[u8]) -> Result<Vec<Vec<u8>>, FrameError> {
        let mut out = Vec::new();
        deframer.push(bytes, |body| out.push(body.to_vec()))?;
        Ok(out)
    }

    #[test]
    fn frames_written_in_a_row_come_back_as_the_same_bodies() {
        let bodies = [vec![1u8], vec![2; 1200], vec![3; MAX_FRAME]];
        let stream: Vec<u8> = bodies
            .iter()
            .flat_map(|body| encode_frame(body).unwrap())
            .collect();
        let mut deframer = Deframer::default();
        assert_eq!(decode_all(&mut deframer, &stream).unwrap(), bodies);
        assert_eq!(deframer.waiting(), 0);
    }

    #[test]
    fn pieces_cut_anywhere_decode_as_the_whole() {
        let bodies = [vec![9u8; 7], vec![4; 300], vec![5; 2]];
        let stream: Vec<u8> = bodies
            .iter()
            .flat_map(|body| encode_frame(body).unwrap())
            .collect();
        for piece in [1, 2, 3, 5, 64, stream.len()] {
            let mut deframer = Deframer::default();
            let mut out = Vec::new();
            for chunk in stream.chunks(piece) {
                deframer
                    .push(chunk, |body| out.push(body.to_vec()))
                    .unwrap();
                assert!(deframer.waiting() < 2 + MAX_FRAME + 1);
            }
            assert_eq!(out, bodies, "pieces of {piece} bytes");
        }
    }

    #[test]
    fn a_zero_length_breaks_the_stream() {
        let mut deframer = Deframer::default();
        assert_eq!(
            decode_all(&mut deframer, &[0, 0, 1]),
            Err(FrameError::ZeroLength)
        );
    }

    #[test]
    fn a_body_a_frame_cannot_count_is_refused() {
        assert_eq!(encode_frame(&[]), Err(FrameError::ZeroLength));
        assert_eq!(
            encode_frame(&vec![0; MAX_FRAME + 1]),
            Err(FrameError::TooLong(MAX_FRAME + 1))
        );
    }
}
