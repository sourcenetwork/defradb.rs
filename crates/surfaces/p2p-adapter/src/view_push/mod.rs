//! View versions pushed over pinc (`defra.view.sync.push`,
//! `proofs/tla/ViewPush.tla`): each version a completed build wrote goes as a
//! direct push to every replicator whose collections include the view, on
//! its own stream protocol, and as a broadcast on the view's topic. A
//! receiver answers a direct push with the receive gate's verdict, and drops
//! a broadcast it would refuse (`defra.view.sync.push.refusal`). A view-only
//! peer admits what it takes, fetching the items of a version pushed with its
//! header alone on the group fetch's own stream protocol.
//!
//! Everything here runs at the network edge; the gate's reads cross to a
//! database worker once per push (`db::DB::view_push_arrival`).

mod budget;
mod group;
mod intake;
mod receiver;
mod refusals;
mod sender;
mod slots;
mod wait;

use std::sync::Arc;
use std::time::Duration;

use defra_pinc::{MessageSigner, Priority, StreamProtocol, StreamRegistration};
use p2p::message::VIEW_PUSH_INLINE_BUDGET;

pub use group::{view_group_protocol, view_group_registration, VIEW_GROUP_TAG};
pub use intake::{intake_cell, IntakeCell, PushIntake};
pub use receiver::{ViewPushHandler, ViewPushReceiver};
pub use refusals::{RefusedPush, ViewPushRefusals};
pub use sender::ViewPusher;

/// The direct view push's stream tag.
pub const VIEW_PUSH_TAG: &[u8] = b"/defra/view-push/1";

/// The largest direct push accepted: the inline budget's items, with room
/// for the header and the message's own fields.
const MAX_VIEW_PUSH: usize = 2 * VIEW_PUSH_INLINE_BUDGET;

/// How long one direct push, its admission check and its reply take at most.
pub const VIEW_PUSH_DEADLINE: Duration = Duration::from_secs(60);

/// The largest reply a direct push gets.
const MAX_VIEW_PUSH_REPLY: usize = 64 * 1024;

/// The direct view push's stream protocol.
pub const fn view_push_protocol() -> StreamProtocol {
    StreamProtocol::new(
        VIEW_PUSH_TAG,
        Priority::Sync,
        MAX_VIEW_PUSH,
        VIEW_PUSH_DEADLINE,
    )
}

/// The registration that answers direct view pushes from `db`, signing as
/// `signer`, taking versions in through `intake`.
pub fn view_push_registration(
    db: Arc<db::DB>,
    signer: MessageSigner,
    intake: IntakeCell,
) -> StreamRegistration {
    (
        view_push_protocol(),
        Arc::new(ViewPushHandler::new(
            ViewPushReceiver::new(db, intake),
            signer,
        )),
    )
}
