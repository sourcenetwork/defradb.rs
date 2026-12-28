//! Message framing on pinc streams: a four-byte big-endian length, then the
//! CBOR body; a CAR reply is raw bytes up to the stream's end.

use std::time::Duration;

use pinc::{Hosted, RecvStream, SendStream};

use p2p::error::{Error, Result};

/// External premise: vendored `pinc` (`vendor/pinc/src/engine/topics.rs`)
/// translates `pinc_broadcast::Refused::TopicsFull` to `pinc::ErrorKind::Busy`
/// with message `"the endpoint tracks as many topics as it can"`.
fn is_topics_full(error: &pinc::Error) -> bool {
    error.kind() == pinc::ErrorKind::Busy
        && error
            .to_string()
            .contains("tracks as many topics as it can")
}

/// A pinc error, with what was being done.
pub fn pinc_error(context: &str, error: pinc::Error) -> Error {
    if is_topics_full(&error) {
        return Error::TopicsFull(format!("{context}: {error}"));
    }
    match error.kind() {
        pinc::ErrorKind::Closed { .. } | pinc::ErrorKind::Shutdown => {
            Error::Transport(format!("{context}: connection closed: {error}"))
        }
        pinc::ErrorKind::Refused => Error::Unauthorized(format!("{context}: {error}")),
        pinc::ErrorKind::Stopped(code) | pinc::ErrorKind::Reset(code) => Error::StreamReset(code),
        pinc::ErrorKind::TimedOut => Error::Transport(format!("{context}: timed out: {error}")),
        _ => Error::Transport(format!("{context}: {error}")),
    }
}

pub fn encode<T>(value: &T) -> Result<Vec<u8>>
where
    T: serde::Serialize,
{
    defra_core::cbor::to_vec(value).map_err(|e| Error::Codec(e.to_string()))
}

/// Decode a CBOR body. Taking it by value frees it once decoded.
pub fn decode<T, Body>(payload: Body) -> Result<T>
where
    T: serde::de::DeserializeOwned,
    Body: AsRef<[u8]>,
{
    defra_core::cbor::from_slice(payload.as_ref()).map_err(|e| Error::Codec(e.to_string()))
}

/// The four-byte big-endian length of `payload`.
pub(crate) fn length_prefix(payload: &[u8]) -> Result<[u8; 4]> {
    u32::try_from(payload.len())
        .map(u32::to_be_bytes)
        .map_err(|_| Error::Codec(format!("a {} byte message is too large", payload.len())))
}

/// Write an encoded body with its length prefix.
pub async fn write_payload<H>(send: &mut SendStream<H>, payload: &[u8]) -> Result<()>
where
    H: Hosted,
{
    let len = length_prefix(payload)?;
    send.write_all(&len)
        .await
        .map_err(|e| pinc_error("write length", e))?;
    send.write_all(payload)
        .await
        .map_err(|e| pinc_error("write payload", e))
}

/// `payload` with its length prefix, as one write.
pub fn frame(payload: &[u8]) -> Result<Vec<u8>> {
    let len = length_prefix(payload)?;
    let mut framed = Vec::with_capacity(len.len() + payload.len());
    framed.extend_from_slice(&len);
    framed.extend_from_slice(payload);
    Ok(framed)
}

pub async fn read_length<H>(recv: &mut RecvStream<H>) -> Result<usize>
where
    H: Hosted,
{
    let mut len = [0u8; 4];
    recv.read_exact(&mut len)
        .await
        .map_err(|e| pinc_error("read length", e))?;
    Ok(u32::from_be_bytes(len) as usize)
}

/// Read a `len`-byte body, giving up once nothing arrives for `idle`.
/// `Ok(None)` means the sender stalled.
pub async fn read_body_until_idle<H>(
    recv: &mut RecvStream<H>,
    len: usize,
    idle: Duration,
) -> Result<Option<Vec<u8>>>
where
    H: Hosted,
{
    let mut payload = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        let Ok(read) = p2p::rt::time::timeout(idle, recv.read(&mut payload[filled..])).await else {
            return Ok(None);
        };
        match read.map_err(|e| pinc_error("read payload", e))? {
            Some(n) => filled += n,
            None => {
                return Err(Error::Codec(format!(
                    "stream ended after {filled} of {len} payload bytes"
                )))
            }
        }
    }
    Ok(Some(payload))
}

pub trait ChunkObserver: FnMut(usize) {}

impl<F> ChunkObserver for F where F: FnMut(usize) {}

/// Read a stream to its end, at most `limit` bytes, calling `on_chunk` with
/// each chunk's size.
pub async fn read_to_end_observed<H, OnChunk>(
    recv: &mut RecvStream<H>,
    limit: usize,
    mut on_chunk: OnChunk,
) -> Result<Vec<u8>>
where
    H: Hosted,
    OnChunk: ChunkObserver,
{
    let mut out = Vec::new();
    let mut buf = vec![0u8; pinc::stream::BLOCK];
    while let Some(n) = recv
        .read(&mut buf)
        .await
        .map_err(|e| pinc_error("read CAR", e))?
    {
        on_chunk(n);
        if out.len() + n > limit {
            return Err(Error::Transport(format!(
                "stream longer than {limit} bytes"
            )));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}
