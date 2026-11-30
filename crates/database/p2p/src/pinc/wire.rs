//! Message framing on pinc streams: a four-byte big-endian length, then the
//! CBOR body; a CAR reply is raw bytes up to the stream's end.

use std::time::Duration;

use pinc::{Hosted, RecvStream, SendStream};

use crate::error::{Error, Result};

/// A pinc error, with what was being done.
pub fn pinc_error(context: &str, error: pinc::Error) -> Error {
    match error.kind() {
        pinc::ErrorKind::Closed { .. } | pinc::ErrorKind::Shutdown => {
            Error::Transport(format!("{context}: connection closed: {error}"))
        }
        pinc::ErrorKind::Refused => Error::Unauthorized(format!("{context}: {error}")),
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

/// Write an encoded body with its length prefix.
pub async fn write_payload<H>(send: &mut SendStream<H>, payload: &[u8]) -> Result<()>
where
    H: Hosted,
{
    let len = u32::try_from(payload.len())
        .map_err(|_| Error::Codec(format!("a {} byte message is too large", payload.len())))?;
    send.write_all(&len.to_be_bytes())
        .await
        .map_err(|e| pinc_error("write length", e))?;
    send.write_all(payload)
        .await
        .map_err(|e| pinc_error("write payload", e))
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
        let Ok(read) = crate::rt::time::timeout(idle, recv.read(&mut payload[filled..])).await
        else {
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

/// Read a bounded legacy CAR or an oversized block sent in bounded frames.
pub async fn read_car_reply<H>(
    recv: &mut RecvStream<H>,
    limit: usize,
    request: &crate::message::CarFetchRequest,
) -> Result<Vec<u8>>
where
    H: Hosted,
{
    use crate::sync::car::chunked;

    let mut buf = vec![0u8; pinc::stream::BLOCK];
    let Some(first) = recv
        .read(&mut buf)
        .await
        .map_err(|e| pinc_error("read CAR", e))?
    else {
        return Ok(Vec::new());
    };
    if first > 0 && buf[0] == chunked::MARKER {
        let mut held = &buf[1..first];
        let mut reader = chunked::Reader::new();
        loop {
            let buf = reader.buffer();
            let count = if let Some(n) = chunked::take_held(&mut held, buf) {
                Some(n)
            } else {
                recv.read(buf)
                    .await
                    .map_err(|error| pinc_error("read chunked CAR", error))?
            };
            if reader.received(count)? {
                return reader.finish(request);
            }
        }
    }

    if first > limit {
        return Err(Error::Transport(format!(
            "stream longer than {limit} bytes"
        )));
    }
    let mut out = buf[..first].to_vec();
    while let Some(n) = recv
        .read(&mut buf)
        .await
        .map_err(|e| pinc_error("read CAR", e))?
    {
        if out.len() + n > limit {
            return Err(Error::Transport(format!(
                "stream longer than {limit} bytes"
            )));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}
