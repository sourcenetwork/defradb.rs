//! An application response proves the remote admitted an explicit dial.

use p2p::error::{Error, Result};
use p2p::message::{IdentityRequest, IdentityResponse};
use pinc::{Connection, Hosted};

use super::addr::node_to_peer_id;
use super::endpoint::CONNECT_TIMEOUT;
use super::requests::read_reply_bytes;
use super::services::{self, MAX_IDENTITY_MSG_SIZE};
use super::wire;

#[derive(Clone, Copy)]
pub(super) enum AdmissionCheck {
    Answered,
    Serving,
}

/// A connection that was not made, and whose node said no. The type tells
/// callers apart what the text of an error could not: a stream that needs a
/// connection is "not connected" only when the dial or the handshake failed at
/// or before the peer.
#[derive(Debug, thiserror::Error)]
pub(super) enum Unconnected {
    /// This node refused or could not start before anything was sent: its
    /// connection table is full, it disconnected the peer, its own access check
    /// refused the peer, or its endpoint stopped.
    #[error("{0}")]
    Here(Error),
    /// The dial or the handshake failed at or before the peer: it was not
    /// found, did not answer in time, or refused the connection.
    #[error("{0}")]
    There(Error),
}

impl Unconnected {
    /// A dial that failed with `error`. The kind says who stopped it: a
    /// refusal of the access check is this node's own (the peer's refusal
    /// closes the connection with [`pinc::DENIED`]), a full table, a stopped
    /// endpoint or a bad configuration never left this node, and a connection
    /// this node closed ends the dial as its own doing. That includes a close for a
    /// protocol rule the peer broke, which pinc also reports as closed on this side
    /// (`Violation`): the node closed it, though for the peer's fault, and pinc
    /// gives no finer kind to tell the two apart. Nothing was sent either way. A connection the peer
    /// closed, a handshake that timed out or found no route, and the rest are
    /// failures at or before the peer.
    pub(super) fn of_dial(error: pinc::Error, check: AdmissionCheck) -> Self {
        let local = match error.kind() {
            pinc::ErrorKind::Busy
            | pinc::ErrorKind::Shutdown
            | pinc::ErrorKind::Config
            | pinc::ErrorKind::Refused
            | pinc::ErrorKind::Closed { by_peer: false, .. } => true,
            pinc::ErrorKind::Closed { by_peer: true, .. }
            | pinc::ErrorKind::TimedOut
            | pinc::ErrorKind::Unreachable
            | pinc::ErrorKind::Reset(_)
            | pinc::ErrorKind::Stopped(_)
            | pinc::ErrorKind::TooLarge => false,
        };
        let told = match check {
            AdmissionCheck::Serving => dial_error(error),
            AdmissionCheck::Answered => wire::pinc_error("dial", error),
        };
        if local {
            Self::Here(told)
        } else {
            Self::There(told)
        }
    }
}

impl From<Unconnected> for Error {
    fn from(unconnected: Unconnected) -> Self {
        match unconnected {
            Unconnected::Here(error) | Unconnected::There(error) => error,
        }
    }
}

pub(super) fn dial_error(error: pinc::Error) -> Error {
    match error.kind() {
        pinc::ErrorKind::Closed {
            code: pinc::DENIED,
            by_peer: true,
        } => Error::Unauthorized("dial: peer refused the connection".to_owned()),
        _ => wire::pinc_error("dial", error),
    }
}

/// A DID is not required: even an identity-unconfigured response proves that
/// the remote reached its admitted service handler. This grants no ACP rights.
pub(super) async fn confirm_serving<H>(connection: &Connection<H>, local: &str) -> Result<()>
where
    H: Hosted,
{
    let probe = async {
        let body = wire::encode(&IdentityRequest::new(local.to_owned()))?;
        let (mut send, mut recv) = connection
            .open_bi_tagged(services::STREAM_IDENTITY)
            .await
            .map_err(|error| wire::pinc_error("open admission probe", error))?;
        send.set_urgency(services::urgency_of(services::STREAM_IDENTITY))
            .await
            .map_err(|error| wire::pinc_error("admission probe urgency", error))?;
        wire::write_payload(&mut send, &body).await?;
        send.finish()
            .await
            .map_err(|error| wire::pinc_error("finish admission probe", error))?;
        let reply = read_reply_bytes(connection, &mut recv, MAX_IDENTITY_MSG_SIZE).await?;
        let response: IdentityResponse = wire::decode(reply)?;
        if response.version != p2p::MESSAGE_VERSION {
            return Err(Error::Codec(format!(
                "unsupported identity reply version {:?}",
                response.version
            )));
        }
        Ok(())
    };
    let result = p2p::rt::time::timeout(CONNECT_TIMEOUT, probe)
        .await
        .map_err(|_| Error::ConnectionTimeout(node_to_peer_id(&connection.remote()).to_string()))?;
    result.map_err(|error| match connection.close_reason() {
        Some(reason)
            if matches!(
                reason.kind(),
                pinc::ErrorKind::Closed {
                    code: pinc::DENIED,
                    by_peer: true
                }
            ) =>
        {
            dial_error(reason)
        }
        _ => error,
    })
}

#[cfg(test)]
#[path = "admission_probe_tests.rs"]
mod tests;
