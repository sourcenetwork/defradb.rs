//! The deferred group fetch on its own stream protocol (`ViewSyncMessages`'
//! `GroupRequest` and `GroupReply`): the responder answers a page of the
//! items its position keys serve for the group now, and the requester asks
//! one page per stream. A node on which the view is not eligible, or that
//! serves no version of the group, answers that it does not serve it.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use defra_core::view_block::GroupingId;
use defra_pinc::{
    verify_signed, InboundStream, MessageSigner, PincTransport, Priority, StreamHandler,
    StreamProtocol, StreamRegistration,
};
use p2p::message::{decode_signed, encode_signed, ViewGroupPage, ViewGroupReply, ViewGroupRequest};
use p2p::transport::PeerId;
use workers::Target;

use crate::{P2PError, P2PResult};

/// The group fetch's stream tag.
pub const VIEW_GROUP_TAG: &[u8] = b"/defra/view-group/1";

/// The most item bytes one page carries beyond its first item
/// (`ViewSyncMessages`' `pageOf` budget).
pub const VIEW_GROUP_PAGE_BUDGET: usize = 1024 * 1024;

/// The largest view item block a page carries, alone when it passes the
/// budget: the message limit document sync works under
/// (`ViewSyncMessages`' `maxBlockBytes`). A responder refuses to send a
/// larger one.
pub const MAX_VIEW_GROUP_ITEM: usize = defra_pinc::services::MAX_MESSAGE_SIZE;

/// The largest request: a view reference, a grouping ID and a header CID.
const MAX_VIEW_GROUP_REQUEST: usize = 16 * 1024;

/// The largest reply: a page within the budget, with room for the CIDs and
/// lengths of its many small items, or a lone item of up to
/// [`MAX_VIEW_GROUP_ITEM`] with its CID, the header CID and the signer's
/// fields (`ViewSyncMessages`' `maxGroupReply`).
const MAX_VIEW_GROUP_REPLY: usize = MAX_VIEW_GROUP_ITEM + 4 * VIEW_GROUP_PAGE_BUDGET;

/// How long one page's exchange takes at most.
const VIEW_GROUP_DEADLINE: Duration = Duration::from_secs(60);

/// The group fetch's stream protocol.
pub const fn view_group_protocol() -> StreamProtocol {
    StreamProtocol::new(
        VIEW_GROUP_TAG,
        Priority::Sync,
        MAX_VIEW_GROUP_REQUEST,
        VIEW_GROUP_DEADLINE,
    )
}

/// The registration that answers group fetches from `db`, signing as
/// `signer`.
pub fn view_group_registration(db: Arc<db::DB>, signer: MessageSigner) -> StreamRegistration {
    (
        view_group_protocol(),
        Arc::new(ViewGroupHandler { db, signer }),
    )
}

/// Answers group fetches.
struct ViewGroupHandler {
    db: Arc<db::DB>,
    signer: MessageSigner,
}

impl ViewGroupHandler {
    async fn serve(&self, stream: &mut InboundStream) -> P2PResult<()> {
        let bytes = stream.request.release();
        let mut request: ViewGroupRequest =
            decode_signed(&bytes).map_err(|error| P2PError::transport(error.to_string()))?;
        verify_signed(&stream.peer, &mut request)
            .map_err(|error| P2PError::transport(error.to_string()))?;
        let mut reply = match self.page(request).await? {
            Some(page) => ViewGroupReply::page(page),
            None => ViewGroupReply::not_served(),
        };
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

    async fn page(&self, request: ViewGroupRequest) -> P2PResult<Option<ViewGroupPage>> {
        let Ok(grouping_id) = <[u8; 32]>::try_from(request.group.as_slice()).map(GroupingId) else {
            return Ok(None);
        };
        let from = u32::try_from(request.from).unwrap_or(u32::MAX);
        let db = Arc::clone(&self.db);
        let collection = request.view.collection;
        let pool = db.pool().cloned();
        let page = workers::run_on(pool.as_ref(), Target::LeastLoaded, move || async move {
            db.view_group_page(&collection, grouping_id, from, VIEW_GROUP_PAGE_BUDGET)
                .await
        })
        .await??;
        if let Some((cid, block)) = page.as_ref().and_then(|page| {
            page.items
                .iter()
                .find(|(_, block)| block.len() > MAX_VIEW_GROUP_ITEM)
        }) {
            return Err(P2PError::transport(format!(
                "view item {cid} is {} bytes; a group fetch carries one of at most \
                 {MAX_VIEW_GROUP_ITEM} bytes",
                block.len()
            )));
        }
        Ok(page.map(|page| ViewGroupPage {
            header: page.header,
            items: page.items,
            next: page.next.map(u64::from),
        }))
    }
}

#[async_trait]
impl StreamHandler for ViewGroupHandler {
    async fn handle(&self, stream: &mut InboundStream) {
        if let Err(error) = self.serve(stream).await {
            tracing::debug!(peer = %stream.peer, %error, "a view group fetch ended unanswered");
        }
    }
}

/// Asks `peer` for one page: `None` when it answers that it does not serve
/// the group. An error is a failure at the network edge, to be retried.
pub async fn fetch_page(
    transport: &PincTransport,
    signer: &MessageSigner,
    peer: &PeerId,
    mut request: ViewGroupRequest,
) -> P2PResult<Option<ViewGroupPage>> {
    signer
        .sign(&mut request)
        .map_err(|error| P2PError::transport(error.to_string()))?;
    let request =
        encode_signed(&request).map_err(|error| P2PError::transport(error.to_string()))?;
    let exchange = async {
        let (mut send, mut recv) = transport
            .open_stream(peer, Vec::new(), &view_group_protocol(), request)
            .await
            .map_err(|error| P2PError::transport(error.to_string()))?;
        send.finish()
            .await
            .map_err(|error| P2PError::transport(error.to_string()))?;
        recv.read_to_end(MAX_VIEW_GROUP_REPLY)
            .await
            .map_err(|error| P2PError::transport(error.to_string()))
    };
    let bytes = p2p::rt::time::timeout(VIEW_GROUP_DEADLINE, exchange)
        .await
        .map_err(|_| P2PError::transport("a view group fetch had no reply in time"))??;
    let mut reply: ViewGroupReply =
        decode_signed(&bytes).map_err(|error| P2PError::transport(error.to_string()))?;
    verify_signed(peer, &mut reply).map_err(|error| P2PError::transport(error.to_string()))?;
    Ok(reply.into_page())
}
