//! A view's output pulled over pinc (`defra.view.sync.pull`,
//! `proofs/tla/ViewPull.tla`): the prolly pull's stream protocol under its
//! own tag, with the view pull's request and answer as its root exchange
//! (`ViewSyncMessages`' `PullAnswer`). The walk compares the peer's
//! view-level tree with this node's; the view items and group headers its
//! differing entries name, and the headers a comparison needs, are fetched
//! by CID on the same stream.
//!
//! Everything here runs at the network edge. Each database read and the
//! admission transaction cross to a database worker once per page or batch
//! (`db::DB::view_pull_answer` and its siblings).

mod history;
mod puller;
mod source;
mod switch;

use std::sync::Arc;

use cid::Cid;
use defra_pinc::prolly_pull::{stream_protocol, PullHandler, RootExchange};
use defra_pinc::{MessageSigner, StreamProtocol, StreamRegistration};
use p2p::message::{ViewPullAnswer, ViewPullRequest};

pub(crate) use history::History;
pub(crate) use puller::admission_target;
pub use puller::{refuse_doc_ids, PeerPull, ViewPuller};
pub use source::ViewPullSource;
pub use switch::SwitchPull;

/// The view pull's stream tag.
pub const VIEW_PULL_TAG: &[u8] = b"/defra/view-pull/1";

/// The view pull's stream protocol.
pub const fn view_pull_protocol() -> StreamProtocol {
    stream_protocol(VIEW_PULL_TAG)
}

/// The view pull's root exchange: the request names the view, the answer
/// the definition the responder serves.
pub struct ViewPullExchange;

impl RootExchange for ViewPullExchange {
    type Request = ViewPullRequest;
    type Answer = ViewPullAnswer;

    fn offered(answer: &ViewPullAnswer) -> Option<Option<Cid>> {
        answer.served().map(|served| served.root)
    }
}

/// The registration that serves view pulls from `db`, signing as `signer`.
pub fn view_pull_registration(db: Arc<db::DB>, signer: MessageSigner) -> StreamRegistration {
    (
        view_pull_protocol(),
        Arc::new(PullHandler::new(ViewPullSource::new(db), signer)),
    )
}
