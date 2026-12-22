//! The receiver: a direct push is answered with the receive gate's verdict,
//! the first refusal that applies in the order `defra.view.sync.push.refusal`
//! gives, or taken; a broadcast the gate would refuse is dropped. A message
//! whose signature does not verify against the peer that carries it is taken
//! as never received (`defra.view.sync.messages_signed`): no answer, nothing
//! taken.

use std::sync::Arc;

use async_trait::async_trait;
use defra_pinc::{verify_signed, InboundStream, MessageSigner, StreamHandler};
use p2p::message::{decode_signed, encode_signed, ViewPush, ViewPushReply};
use p2p::sync::receive_gate::ArrivalRefusal;
use p2p::transport::PeerId;
use views::sync::{PushedBlocks, PushedVersion, Verdict};
use workers::Target;

use crate::{P2PError, P2PResult};

/// The refusal a direct push gets for `verdict`; `None` when it is taken.
pub fn refusal_of(verdict: Verdict) -> Option<ArrivalRefusal> {
    match verdict {
        Verdict::Take => None,
        Verdict::NotSyncable => Some(ArrivalRefusal::ViewNotSyncable),
        Verdict::MaintainedHere => Some(ArrivalRefusal::ViewMaintainedHere),
        Verdict::NotServed => Some(ArrivalRefusal::ViewDefinitionNotServed),
        Verdict::Invalid => Some(ArrivalRefusal::ViewBlockInvalid),
    }
}

/// Judges the view versions peers push or broadcast to this node.
pub struct ViewPushReceiver {
    db: Arc<db::DB>,
}

impl ViewPushReceiver {
    /// A receiver for `db`'s views.
    pub fn new(db: Arc<db::DB>) -> Self {
        Self { db }
    }

    /// The gate's verdict on `push`, a message `peer` sent and signed;
    /// a taken version goes on to its admission.
    pub async fn receive(&self, peer: &PeerId, mut push: ViewPush) -> P2PResult<Verdict> {
        verify_signed(peer, &mut push).map_err(|error| P2PError::transport(error.to_string()))?;
        let ViewPush {
            view,
            items,
            header,
            deferred,
            ..
        } = push;
        let pushed = PushedBlocks {
            header,
            items: items
                .into_iter()
                .map(serde_bytes::ByteBuf::into_vec)
                .collect(),
            deferred,
        };
        let db = Arc::clone(&self.db);
        let collection = view.collection.clone();
        let pool = db.pool().cloned();
        let arrival = workers::run_on(pool.as_ref(), Target::LeastLoaded, move || async move {
            db.view_push_arrival(&collection, view.definition, pushed)
                .await
        })
        .await??;
        if let Some(version) = arrival.version {
            take(peer, &view.collection, version);
        }
        Ok(arrival.verdict)
    }
}

/// Where a taken version goes. Admitting a pushed version on a view-only
/// peer (staging, competing heads, the head choice) is #4711; until it is
/// built, a taken version is acknowledged and not admitted, and the view
/// keeps what its pulls brought.
fn take(peer: &PeerId, collection: &str, version: PushedVersion) {
    let header = match &version {
        PushedVersion::Whole(version) => version.header_cid,
        PushedVersion::HeaderOnly { header_cid, .. } => *header_cid,
    };
    tracing::debug!(%peer, collection, %header, "a pushed view version was taken; its admission is #4711");
}

/// Answers direct view pushes.
pub struct ViewPushHandler {
    receiver: ViewPushReceiver,
    signer: MessageSigner,
}

impl ViewPushHandler {
    /// A handler judging with `receiver`, signing its replies as `signer`.
    pub fn new(receiver: ViewPushReceiver, signer: MessageSigner) -> Self {
        Self { receiver, signer }
    }

    async fn serve(&self, stream: &mut InboundStream) -> P2PResult<()> {
        let bytes = stream.request.release();
        let push: ViewPush =
            decode_signed(&bytes).map_err(|error| P2PError::transport(error.to_string()))?;
        let verdict = self.receiver.receive(&stream.peer, push).await?;
        let mut reply =
            ViewPushReply::new(refusal_of(verdict).map(|refusal| refusal.message().to_owned()));
        self.signer
            .sign(&mut reply)
            .map_err(|error| P2PError::transport(error.to_string()))?;
        let reply =
            encode_signed(&reply).map_err(|error| P2PError::transport(error.to_string()))?;
        stream
            .send
            .write_vec(reply)
            .await
            .map_err(|error| P2PError::transport(error.to_string()))?;
        stream
            .send
            .finish()
            .await
            .map_err(|error| P2PError::transport(error.to_string()))
    }
}

#[async_trait]
impl StreamHandler for ViewPushHandler {
    async fn handle(&self, stream: &mut InboundStream) {
        if let Err(error) = self.serve(stream).await {
            tracing::debug!(peer = %stream.peer, %error, "a view push ended unanswered");
        }
    }
}

/// Judges a broadcast `data` that `source` published on a view's topic: a
/// broadcast the gate would refuse is dropped, unanswered
/// (`defra.view.sync.push.refusal`).
pub async fn receive_broadcast(receiver: &ViewPushReceiver, source: &PeerId, data: &[u8]) {
    let push: ViewPush = match decode_signed(data) {
        Ok(push) => push,
        Err(error) => {
            tracing::debug!(%source, %error, "a view broadcast that does not decode was dropped");
            return;
        }
    };
    match receiver.receive(source, push).await {
        Ok(Verdict::Take) => {}
        Ok(verdict) => {
            tracing::debug!(%source, ?verdict, "a view broadcast was dropped");
        }
        Err(error) => {
            tracing::debug!(%source, %error, "a view broadcast was dropped");
        }
    }
}
