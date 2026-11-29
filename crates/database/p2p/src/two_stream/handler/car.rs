//! CAR stream protocol handler methods.

use cid::Cid;
use futures::AsyncReadExt;
use libp2p::PeerId;
use libp2p::Stream;

use crate::error::{Error, Result};
use crate::message::CarFetchRequest;
use crate::sync::car::MAX_HAVE_CIDS;
use crate::two_stream::event::TwoStreamEvent;

use super::TwoStreamHandler;

/// Marks a CAR request carrying the full paged request after the legacy root
/// and haves. The first byte is not a valid CID version, so an older responder
/// stops reading CIDs there and still sees the unchanged root and haves.
const PAGED_REQUEST_TAG: &[u8] = b"\xffdefra-car-page-v1";

async fn read_stream(
    stream: &mut Stream,
    max_size: u64,
    timeout: std::time::Duration,
) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    crate::rt::time::timeout(timeout, stream.take(max_size).read_to_end(&mut buf))
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "CAR stream read timed out")
        })??;
    Ok(buf)
}

/// A CAR request: the root CID's bytes, then each have CID's bytes. A CID is
/// self-delimiting, and a responder that predates haves reads the root alone,
/// so the request it sees is unchanged.
pub(crate) fn encode_car_request(root_cid: &Cid, haves: &[Cid]) -> Vec<u8> {
    let mut out = root_cid.to_bytes();
    for have in haves.iter().take(MAX_HAVE_CIDS) {
        out.extend_from_slice(&have.to_bytes());
    }
    out
}

/// Encode a CAR request, adding the paged request envelope only when the
/// legacy root-and-haves fields cannot express it.
pub(crate) fn encode_car_fetch_request(request: &CarFetchRequest) -> Result<Vec<u8>> {
    let legacy = request.recursive
        && request.max_depth.is_none()
        && request.wanted_cids == [request.root_cid];
    let mut out = encode_car_request(&request.root_cid, &request.have_cids);
    if !legacy {
        out.extend_from_slice(PAGED_REQUEST_TAG);
        out.extend_from_slice(
            &defra_core::cbor::to_vec(request)
                .map_err(|error| Error::Codec(format!("encode CAR request: {error}")))?,
        );
    }
    Ok(out)
}

/// The root and the haves of a CAR request: at most [`MAX_HAVE_CIDS`] haves,
/// ignoring any bytes after the last whole CID.
pub(crate) fn decode_car_request(buf: &[u8]) -> Result<CarFetchRequest> {
    let mut cursor = std::io::Cursor::new(buf);
    let root_cid = Cid::read_bytes(&mut cursor)
        .map_err(|e| Error::InvalidCid(format!("invalid CID in CAR request: {}", e)))?;
    let mut haves = Vec::new();
    while (cursor.position() as usize) < buf.len() && haves.len() < MAX_HAVE_CIDS {
        let start = cursor.position();
        match Cid::read_bytes(&mut cursor) {
            Ok(have) => haves.push(have),
            Err(_) => {
                // A paged-request tag is not a CID. Rewind so the tag parser
                // below sees it from its first byte.
                cursor.set_position(start);
                break;
            }
        }
    }
    let rest = &buf[cursor.position() as usize..];
    let Some(paged) = rest.strip_prefix(PAGED_REQUEST_TAG) else {
        return Ok(CarFetchRequest::full_dag(root_cid).with_haves(haves));
    };
    let request: CarFetchRequest = defra_core::cbor::from_slice(paged)
        .map_err(|error| Error::Codec(format!("decode paged CAR request: {error}")))?;
    if request.root_cid != root_cid || request.have_cids != haves {
        return Err(Error::Codec(
            "paged CAR request disagrees with its legacy fields".into(),
        ));
    }
    Ok(request)
}

#[cfg(test)]
#[path = "../../../tests/unit/car_request_stream.rs"]
mod request_tests;

impl TwoStreamHandler {
    /// Handle an incoming CAR request stream.
    ///
    /// The request is raw CID bytes (self-describing, no CBOR wrapper).
    pub async fn handle_car_request_stream(
        peer_id: PeerId,
        mut stream: Stream,
        max_car_size: u64,
        stream_read_timeout: std::time::Duration,
    ) -> Result<TwoStreamEvent> {
        let buf = read_stream(&mut stream, max_car_size, stream_read_timeout)
            .await
            .map_err(|e| Error::Transport(format!("failed to read CAR request: {}", e)))?;

        let request = decode_car_request(&buf)?;

        Ok(TwoStreamEvent::CarFetchRequest { peer_id, request })
    }

    /// Handle an incoming CAR response stream.
    ///
    /// The response's request root identifies the original fetch even when
    /// the CAR lists continuation roots. Older responses use the first root.
    pub async fn handle_car_response_stream(
        peer_id: PeerId,
        mut stream: Stream,
        max_car_size: u64,
        stream_read_timeout: std::time::Duration,
    ) -> Result<TwoStreamEvent> {
        let car_data = read_stream(&mut stream, max_car_size, stream_read_timeout)
            .await
            .map_err(|e| Error::Transport(format!("failed to read CAR response: {}", e)))?;

        // Extract the root CID from the CAR header for event routing
        let (roots, _) = crate::sync::car::decode_car(&car_data)?;
        let root_cid = crate::sync::car::decode_car_response_root(&car_data)?
            .or_else(|| roots.first().copied())
            .ok_or_else(|| Error::Codec("CAR response has no roots".into()))?;

        Ok(TwoStreamEvent::CarFetchResponse {
            peer_id,
            root_cid,
            car_data,
        })
    }

    /// Send a CAR request to a peer (raw CID bytes on the CAR request protocol).
    pub async fn send_car_fetch_request(
        &mut self,
        peer_id: PeerId,
        request: CarFetchRequest,
    ) -> Result<()> {
        use futures::AsyncWriteExt;

        let mut stream = self
            .control
            .open_stream(peer_id, Self::car_request_protocol())
            .await
            .map_err(|e| Error::Transport(format!("failed to open CAR request stream: {}", e)))?;

        stream
            .write_all(&encode_car_fetch_request(&request)?)
            .await
            .map_err(|e| Error::Transport(format!("failed to write CAR request: {}", e)))?;
        stream
            .close()
            .await
            .map_err(|e| Error::Transport(format!("failed to close CAR request stream: {}", e)))?;

        tracing::debug!(
            peer_id = %peer_id,
            root_cid = %request.root_cid,
            requested_count = request.wanted_cids.len(),
            "Sent CAR request"
        );

        Ok(())
    }

    /// Send a CAR response to a peer (raw CARv1 bytes on the CAR response protocol).
    pub async fn send_car_response(&mut self, peer_id: PeerId, car_data: Vec<u8>) -> Result<()> {
        use futures::AsyncWriteExt;

        let mut stream = self
            .control
            .open_stream(peer_id, Self::car_response_protocol())
            .await
            .map_err(|e| Error::Transport(format!("failed to open CAR response stream: {}", e)))?;

        stream
            .write_all(&car_data)
            .await
            .map_err(|e| Error::Transport(format!("failed to write CAR response: {}", e)))?;
        stream
            .close()
            .await
            .map_err(|e| Error::Transport(format!("failed to close CAR response stream: {}", e)))?;

        tracing::debug!(
            peer_id = %peer_id,
            car_bytes = car_data.len(),
            "Sent CAR response"
        );

        Ok(())
    }
}
