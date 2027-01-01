//! The receiver: a direct push is answered with the receive gate's verdict,
//! the first refusal that applies in the order `defra.view.sync.push.refusal`
//! gives, or taken; a broadcast the gate would refuse is dropped. A message
//! whose signature does not verify against the peer that carries it is taken
//! as never received (`defra.view.sync.messages_signed`): no answer, nothing
//! taken. A taken version goes to the intake (`view_push/intake.rs`), which
//! admits it, or stages it and starts its fetch, before the push is answered.
//! A push is answered as taken only when the intake did one of the two: one
//! it could not save is judged again, or not answered, which the sender takes
//! for a transient failure (`proofs/tla/ViewPush.tla`'s `INV_TakenIsSaved`).

use std::sync::Arc;

use async_trait::async_trait;
use defra_pinc::{verify_signed, InboundStream, MessageSigner, StreamHandler};
use p2p::message::{decode_signed, encode_signed, ViewPush, ViewPushReply, ViewRef};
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

    /// Has the staged versions' fetches ask at once, as a peer connected.
    pub fn peer_connected(&self) {
        if let Some(intake) = self.intake.get() {
            intake.peer_connected();
        }
    }

    /// The gate's verdict on `push`, a message `peer` sent and signed,
    /// `direct` when it is answered and not a broadcast; a taken version goes
    /// on to its admission.
    pub async fn receive(
        &self,
        peer: &PeerId,
        mut push: ViewPush,
        direct: bool,
    ) -> P2PResult<Verdict> {
        verify_signed(peer, &mut push).map_err(|error| P2PError::transport(error.to_string()))?;
        let ViewPush {
            view,
            items,
            header,
            deferred,
            ..
        } = push;
        let again = PushedBlocks {
            header: header.clone(),
            items: Vec::new(),
            deferred: true,
        };
        let pushed = PushedBlocks {
            header,
            items: items
                .into_iter()
                .map(serde_bytes::ByteBuf::into_vec)
                .collect(),
            deferred,
        };
        let arrival = self.judge(&view, pushed).await?;
        let (Some(version), Some(short_id)) = (arrival.version, arrival.view) else {
            return Ok(arrival.verdict);
        };
        let Some(intake) = self.intake.get() else {
            return Err(P2PError::transport(
                "the peer has not started taking view versions yet",
            ));
        };
        let taken = Box::pin(intake.take(
            peer,
            &view.collection,
            short_id,
            version,
            arrival.building,
            direct,
        ))
        .await?;
        if taken {
            return Ok(Verdict::Take);
        }
        match self.judge(&view, again).await?.verdict {
            Verdict::Take => Err(P2PError::transport(
                "the view's definitions changed while a pushed version was taken",
            )),
            refused => Ok(refused),
        }
    }

    /// The gate's verdict on `pushed`, a version of `view`.
    async fn judge(&self, view: &ViewRef, pushed: PushedBlocks) -> P2PResult<db::PushArrival> {
        let db = Arc::clone(&self.db);
        let (collection, definition) = (view.collection.clone(), view.definition);
        let pool = db.pool().cloned();
        Ok(
            workers::run_on(pool.as_ref(), Target::LeastLoaded, move || async move {
                db.view_push_arrival(&collection, definition, pushed).await
            })
            .await??,
        )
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
        // The request keeps its room in the peer's budget until it is answered,
        // since what is read from it takes memory too.
        let push: ViewPush = decode_signed(&stream.request)
            .map_err(|error| P2PError::transport(error.to_string()))?;
        let verdict = self.receiver.receive(&stream.peer, push, true).await?;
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
    match receiver.receive(source, push, false).await {
        Ok(Verdict::Take) => {}
        Ok(verdict) => {
            tracing::debug!(%source, ?verdict, "a view broadcast was dropped");
        }
        Err(error) => {
            tracing::debug!(%source, %error, "a view broadcast was dropped");
        }
    }
}
