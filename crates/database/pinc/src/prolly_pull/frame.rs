//! A pull's messages on its stream: each a four-byte big-endian length, then
//! the message, as every Defra stream frames its own.

use std::time::Duration;

use p2p::error::Error as P2pError;

use super::super::protocol_stream::{ProtocolRecvStream, ProtocolSendStream};
use super::super::{wire, Result};

/// Writes `message` as one frame.
pub(super) async fn write_frame(send: &mut ProtocolSendStream, message: &[u8]) -> Result<()> {
    send.write_vec(wire::frame(message)?).await
}

/// Reads the next frame, of at most `limit` bytes, waiting at most `deadline`
/// for it: `None` once the stream ended cleanly between frames.
pub(super) async fn read_frame(
    recv: &mut ProtocolRecvStream,
    limit: usize,
    deadline: Duration,
) -> Result<Option<Vec<u8>>> {
    p2p::rt::time::timeout(deadline, read_frame_now(recv, limit))
        .await
        .map_err(|_| P2pError::Transport("timed out waiting for a pull message".to_owned()))?
}

async fn read_frame_now(recv: &mut ProtocolRecvStream, limit: usize) -> Result<Option<Vec<u8>>> {
    let mut length = [0u8; 4];
    let mut filled = 0;
    while filled < length.len() {
        match recv.read(&mut length[filled..]).await? {
            Some(n) if n > 0 => filled += n,
            _ if filled == 0 => return Ok(None),
            _ => {
                return Err(P2pError::Codec(format!(
                    "a pull message ended after {filled} of its 4 length bytes"
                ))
                .into())
            }
        }
    }
    let length = u32::from_be_bytes(length) as usize;
    if length > limit {
        return Err(P2pError::Codec(format!(
            "a pull message of {length} bytes is over its limit of {limit}"
        ))
        .into());
    }
    let mut message = vec![0u8; length];
    recv.read_exact(&mut message).await?;
    Ok(Some(message))
}
