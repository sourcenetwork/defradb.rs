//! Opening a stream for an embedder protocol.

use std::rc::Rc;

use pinc::Hosted;

use p2p::error::Error as P2pError;
use p2p::transport::{PeerAddr, PeerId};

use super::addr::{parse_node_id, socket_addrs};
use super::admission_probe::Unconnected;
use super::endpoint::Node;
use super::protocol_stream::{bridge, ProtocolRecvStream, ProtocolSendStream};
use super::requests::OPEN_STREAM_TIMEOUT;
use super::stream_protocols::StreamProtocol;
use super::wire;
use super::{Error, Result};

impl<H> Node<H>
where
    H: Hosted + 'static,
{
    /// Open a `protocol` stream to `peer_id`, dialing `addrs` if no
    /// connection is held, and write `request` as its first message. The
    /// halves' pumps run on this thread until each half is done.
    ///
    /// The pumps start before anything is written, and the request goes
    /// through them: an open refused busy drops the pinc stream with nothing
    /// on it, so the peer never serves a request its opener was told failed.
    pub(super) async fn open_protocol_stream(
        self: &Rc<Self>,
        peer_id: &PeerId,
        addrs: Vec<PeerAddr>,
        protocol: StreamProtocol,
        request: Vec<u8>,
    ) -> Result<(ProtocolSendStream, ProtocolRecvStream)> {
        if request.len() > protocol.max_message {
            return Err(P2pError::RequestTooLarge {
                tag: String::from_utf8_lossy(protocol.tag).into_owned(),
                len: request.len(),
                max: protocol.max_message,
            }
            .into());
        }
        let peer = parse_node_id(peer_id.as_str()).map_err(Error::InvalidPeerId)?;
        let connection =
            self.connection(&peer, socket_addrs(&addrs))
                .await
                .map_err(|unconnected| match unconnected {
                    Unconnected::Here(error) => Error::NotSent(error),
                    Unconnected::There(error) => Error::NotConnected(error),
                })?;
        let (mut send, recv) =
            p2p::rt::time::timeout(OPEN_STREAM_TIMEOUT, connection.open_bi_tagged(protocol.tag))
                .await
                .map_err(|_| P2pError::StreamOpen {
                    peer_id: peer_id.to_string(),
                    protocol: String::from_utf8_lossy(protocol.tag).into_owned(),
                    reason: "timed out opening a pinc stream".to_owned(),
                })?
                .map_err(|source| Error::protocol("open stream", source))?;
        send.set_urgency(protocol.priority.urgency())
            .await
            .map_err(|source| Error::protocol("stream urgency", source))?;
        let (mut send, recv, pump_send, pump_recv, _) = bridge(send, recv, 0);
        let pumps = async move {
            futures::join!(pump_send, pump_recv);
        };
        if self.spawn(pumps).is_none() {
            return Err(Error::EndpointBusy);
        }
        send.write_vec(wire::frame(&request)?).await?;
        Ok((send, recv))
    }
}
