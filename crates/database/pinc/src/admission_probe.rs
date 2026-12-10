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
