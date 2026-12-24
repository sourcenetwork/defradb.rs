//! The receiver: a direct push is answered with the receive gate's verdict,
//! the first refusal that applies in the order `defra.view.sync.push.refusal`
//! gives, or taken; a broadcast the gate would refuse is dropped. A message
//! whose signature does not verify against the peer that carries it is taken
//! as never received (`defra.view.sync.messages_signed`): no answer, nothing
//! taken. A taken version goes to the intake (`view_push/intake.rs`), which
//! admits it, or stages it and starts its fetch, before the push is answered.

use std::sync::Arc;

use async_trait::async_trait;
use defra_pinc::{verify_signed, InboundStream, MessageSigner, StreamHandler};
use p2p::message::{decode_signed, encode_signed, ViewPush, ViewPushReply};
use p2p::sync::receive_gate::ArrivalRefusal;
use p2p::transport::PeerId;
use views::sync::{PushedBlocks, Verdict};
use workers::Target;

use super::intake::IntakeCell;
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

/// Judges the view versions peers push or broadcast to this node, and hands
/// a taken one to its intake.
pub struct ViewPushReceiver {
    db: Arc<db::DB>,
    intake: IntakeCell,
}

impl ViewPushReceiver {
    /// A receiver for `db`'s views, taking versions in through `intake` once
    /// it is set.
    pub fn new(db: Arc<db::DB>, intake: IntakeCell) -> Self {
        Self { db, intake }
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
        if let (Some(version), Some(short_id)) = (arrival.version, arrival.view) {
            match self.intake.get() {
                Some(intake) => {
                    Box::pin(intake.take(
                        peer,
                        &view.collection,
                        short_id,
                        version,
                        arrival.building,
                    ))
                    .await;
                }
                None => {
                    tracing::debug!(%peer, collection = %view.collection, "a view push taken before the peer started was not admitted");
                }
            }
        }
        Ok(arrival.verdict)
    }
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
