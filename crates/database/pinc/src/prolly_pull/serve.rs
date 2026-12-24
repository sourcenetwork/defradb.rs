//! The responder's side of a pull.

use async_trait::async_trait;
use p2p::message::{decode_signed, encode_signed, ProllyNodeReply, ProllyNodeRequest};
use serde_bytes::ByteBuf;
use tracing::debug;

use super::frame::{read_frame, write_frame};
use super::{
    check_entry, NodeSource, RootExchange, TreeSource, MAX_NODES_PER_REQUEST, MAX_PULL_REQUEST,
    NODE_PAGE_BYTES, PULL_MESSAGE_DEADLINE,
};
use crate::message_signer::{verify_signed, MessageSigner};
use crate::stream_protocols::{InboundStream, StreamHandler};
use crate::Result;

/// Serves pulls from a [`TreeSource`], signing every message it sends as
/// `signer`. A message that is not signed by the peer whose connection
/// carries it is never answered: a root request gets no answer, and a node
/// request ends the stream unanswered.
pub struct PullHandler<T> {
    source: T,
    signer: MessageSigner,
}

impl<T> PullHandler<T>
where
    T: TreeSource,
{
    /// A handler answering from `source` as `signer`.
    pub fn new(source: T, signer: MessageSigner) -> Self {
        Self { source, signer }
    }

    async fn serve(&self, stream: &mut InboundStream) -> Result<()> {
        let bytes = stream.request.release();
        let mut request: <T::Exchange as RootExchange>::Request = decode_signed(&bytes)?;
        verify_signed(&stream.peer, &mut request)?;
        let (mut answer, nodes) = self.source.answer(&stream.peer, &request).await?;
        let offered = T::Exchange::offered(&answer);
        self.signer.sign(&mut answer)?;
        write_frame(&mut stream.send, &encode_signed(&answer)?).await?;
        if let (Some(Some(_)), Some(mut nodes)) = (offered, nodes) {
            while let Some(frame) =
                read_frame(&mut stream.recv, MAX_PULL_REQUEST, PULL_MESSAGE_DEADLINE).await?
            {
                let mut request: ProllyNodeRequest = decode_signed(&frame)?;
                verify_signed(&stream.peer, &mut request)?;
                let mut reply = ProllyNodeReply::new(page(&mut nodes, &request).await?);
                self.signer.sign(&mut reply)?;
                write_frame(&mut stream.send, &encode_signed(&reply)?).await?;
            }
        }
        stream.send.finish().await
    }
}

#[async_trait]
impl<T> StreamHandler for PullHandler<T>
where
    T: TreeSource,
{
    async fn handle(&self, stream: &mut InboundStream) {
        if let Err(error) = self.serve(stream).await {
            debug!(peer = %stream.peer, %error, "prolly pull ended unanswered");
        }
    }
}

/// The page answering `request`: the entries it asks for, from the front of
/// its list and in its order, while they fit [`NODE_PAGE_BYTES`] and the
/// source holds them. Every tree node fits a page alone, being within
/// [`MAX_PULL_NODE_BYTES`](super::MAX_PULL_NODE_BYTES); only a block may pass
/// the budget, alone, up to [`MAX_PULL_BLOCK_BYTES`](super::MAX_PULL_BLOCK_BYTES).
/// An entry past its cap fails the page ([`check_entry`]), so the stream ends
/// unanswered rather than with a reply no opener reads. Every source's page,
/// [`NodeSource::page`]'s default and each override, is checked here.
async fn page<N>(nodes: &mut N, request: &ProllyNodeRequest) -> Result<Vec<(cid::Cid, ByteBuf)>>
where
    N: NodeSource,
{
    if request.nodes.len() > MAX_NODES_PER_REQUEST {
        return Err(p2p::Error::Codec(format!(
            "a node request asks for {} nodes; the most is {MAX_NODES_PER_REQUEST}",
            request.nodes.len()
        ))
        .into());
    }
    let page = nodes.page(&request.nodes, NODE_PAGE_BYTES).await?;
    for (cid, bytes) in &page {
        check_entry(cid, bytes.len())?;
    }
    Ok(page
        .into_iter()
        .map(|(cid, bytes)| (cid, ByteBuf::from(bytes)))
        .collect())
}

#[cfg(test)]
mod tests {
    use prolly::Hash;

    use super::*;
    use crate::prolly_pull::{node_cid, MAX_PULL_BLOCK_BYTES, MAX_PULL_NODE_BYTES};

    /// Holds every node but `missing`, each `size` bytes long.
    struct Sized {
        size: usize,
        missing: Option<Hash>,
    }

    #[async_trait]
    impl NodeSource for Sized {
        async fn node(&mut self, hash: &Hash) -> Result<Option<Vec<u8>>> {
            Ok((self.missing != Some(*hash)).then(|| vec![0; self.size]))
        }

        async fn block(&mut self, _cid: &cid::Cid) -> Result<Option<Vec<u8>>> {
            Ok(Some(vec![0; self.size]))
        }
    }

    /// A request for `count` blocks: DAG-CBOR CIDs, which name no node.
    fn blocks(count: u8) -> ProllyNodeRequest {
        ProllyNodeRequest::new(
            (0..count)
                .map(|n| cid::Cid::new_v1(0x71, *node_cid(&Hash::of(&[n])).hash()))
                .collect(),
        )
    }

    #[test]
    fn a_block_past_the_page_budget_goes_alone_and_one_past_the_message_limit_is_refused() {
        let mut source = Sized {
            size: NODE_PAGE_BYTES + 1,
            missing: None,
        };
        assert_eq!(page_of(&mut source, &blocks(3)).len(), 1);
        source.size = MAX_PULL_BLOCK_BYTES;
        assert_eq!(page_of(&mut source, &blocks(3)).len(), 1);
        source.size = MAX_PULL_BLOCK_BYTES + 1;
        let refused = workers::block_on(page(&mut source, &blocks(1))).unwrap();
        assert!(refused.is_err());
    }

    fn request(count: u8) -> ProllyNodeRequest {
        ProllyNodeRequest::new((0..count).map(|n| node_cid(&Hash::of(&[n]))).collect())
    }

    fn page_of(source: &mut Sized, request: &ProllyNodeRequest) -> Vec<(cid::Cid, ByteBuf)> {
        workers::block_on(page(source, request)).unwrap().unwrap()
    }

    #[test]
    fn a_page_is_a_run_from_the_front_within_its_bytes() {
        let request = request(20);
        let mut source = Sized {
            size: 60 * 1024,
            missing: None,
        };
        let page = page_of(&mut source, &request);
        assert_eq!(page.len(), 17);
        let cids: Vec<_> = page.iter().map(|(cid, _)| *cid).collect();
        assert_eq!(cids, request.nodes[..17]);
    }

    #[test]
    fn a_node_at_the_node_cap_goes_and_one_past_it_is_refused() {
        let mut source = Sized {
            size: MAX_PULL_NODE_BYTES,
            missing: None,
        };
        let full = page_of(&mut source, &request(20));
        assert_eq!(full.len(), NODE_PAGE_BYTES / MAX_PULL_NODE_BYTES);
        source.size = MAX_PULL_NODE_BYTES + 1;
        let refused = workers::block_on(page(&mut source, &request(1))).unwrap();
        assert!(refused.is_err());
    }

    #[test]
    fn a_page_stops_before_a_node_the_source_lacks() {
        let request = request(4);
        let mut source = Sized {
            size: 10,
            missing: Some(Hash::of(&[2])),
        };
        assert_eq!(page_of(&mut source, &request).len(), 2);
        source.missing = Some(Hash::of(&[0]));
        assert!(page_of(&mut source, &request).is_empty());
    }

    #[test]
    fn a_request_for_too_many_nodes_is_refused() {
        let nodes = vec![node_cid(&Hash::of(b"n")); MAX_NODES_PER_REQUEST + 1];
        let mut source = Sized {
            size: 1,
            missing: None,
        };
        let refused = workers::block_on(page(&mut source, &ProllyNodeRequest::new(nodes))).unwrap();
        assert!(refused.is_err());
    }
}
