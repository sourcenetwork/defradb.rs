//! The opener's side of a pull.

use std::collections::VecDeque;
use std::num::NonZeroUsize;

use cid::Cid;
use p2p::message::{decode_signed, encode_signed, ProllyNodeReply, ProllyNodeRequest};
use p2p::transport::{PeerAddr, PeerId};
use prolly::{Difference, Hash, Progress, RemoteWalk, Store, Tree};

use super::frame::{read_frame, write_frame};
use super::{
    node_cid, node_hash, RootExchange, MAX_NODES_PER_REQUEST, MAX_PULL_BLOCK_REPLY, MAX_PULL_REPLY,
    PULL_MESSAGE_DEADLINE,
};
use crate::message_signer::{verify_signed, MessageSigner};
use crate::protocol_stream::{ProtocolRecvStream, ProtocolSendStream};
use crate::stream_protocols::StreamProtocol;
use crate::{Error, PincTransport, Result};

/// A pull whose root request a peer answered. Dropping it unfinished resets
/// its stream.
pub struct Pull {
    peer: PeerId,
    signer: MessageSigner,
    send: ProtocolSendStream,
    recv: ProtocolRecvStream,
    offered: Option<Option<Hash>>,
    received: usize,
}

impl Pull {
    /// Opens a pull of `protocol` to `peer`, dialing `addrs` if the two share
    /// no connection, and asks for a root with `request`, signed as `signer`.
    /// Returns the peer's answer and the pull, ready to walk.
    ///
    /// An answer that is not the peer's, signed, and well formed is taken as
    /// no answer: the pull fails with [`Error::PullUnanswered`], so the caller
    /// asks the next peer. So does every bad reply after it, a node that
    /// fails the walk's checks included.
    pub async fn open<E>(
        transport: &PincTransport,
        peer: &PeerId,
        addrs: Vec<PeerAddr>,
        protocol: &StreamProtocol,
        signer: &MessageSigner,
        mut request: E::Request,
    ) -> Result<(E::Answer, Self)>
    where
        E: RootExchange,
    {
        signer.sign(&mut request)?;
        let (send, recv) = transport
            .open_stream(peer, addrs, protocol, encode_signed(&request)?)
            .await?;
        let mut pull = Self {
            peer: peer.clone(),
            signer: signer.clone(),
            send,
            recv,
            offered: None,
            received: 0,
        };
        let mut answer: E::Answer = pull.answer(MAX_PULL_REPLY).await?;
        verify_signed(peer, &mut answer).map_err(|error| pull.unanswered(error))?;
        pull.offered = match E::offered(&answer) {
            None => None,
            Some(None) => Some(None),
            Some(Some(cid)) => {
                Some(Some(node_hash(&cid).ok_or_else(|| {
                    pull.unanswered("its root is not a node CID")
                })?))
            }
        };
        Ok((answer, pull))
    }

    /// The root the peer offered: `None` when it serves no tree for the
    /// request, `Some(None)` for an empty tree.
    pub fn offered(&self) -> Option<Option<Hash>> {
        self.offered
    }

    /// Ends the pull without walking, letting the peer go.
    pub async fn finish(mut self) -> Result<()> {
        self.send.finish().await
    }

    /// Starts the walk of `local`, read from `store`, against the offered
    /// tree, holding at most `frontier` of the peer's nodes beyond the open
    /// path (see [`RemoteWalk::new`]). Refused when the peer offered no tree:
    /// absence is never taken as an empty tree.
    pub async fn walk<'s, S>(
        self,
        store: &'s S,
        local: &Tree,
        frontier: NonZeroUsize,
    ) -> Result<PullWalk<'s, S>>
    where
        S: Store,
    {
        let Some(remote) = self.offered else {
            return Err(self.unanswered("it serves no tree for the request"));
        };
        let walk = RemoteWalk::new(store, local, remote, frontier).await?;
        Ok(PullWalk { pull: self, walk })
    }

    /// How many of the peer's nodes the pull has taken.
    pub fn nodes_received(&self) -> usize {
        self.received
    }

    /// Fetches the blocks `cids` names that are not tree nodes, by CID, on
    /// the pull's stream: each page the peer sends is a run from the front of
    /// what was asked, or one lone block of up to
    /// [`MAX_PULL_BLOCK_BYTES`](super::MAX_PULL_BLOCK_BYTES). A block the peer does not serve is left out of what
    /// this returns, never taken as an error; the caller checks each block
    /// against its CID.
    pub async fn fetch_blocks(&mut self, cids: Vec<Cid>) -> Result<Vec<(Cid, Vec<u8>)>> {
        self.fetch_within(&mut VecDeque::from(cids), usize::MAX)
            .await
    }

    /// [`fetch_blocks`](Self::fetch_blocks), taking from the front of
    /// `wanted` until the blocks reach `limit` bytes: they exceed it by less
    /// than one reply, and what is left of `wanted` is still to fetch
    /// (`proofs/lean/ViewPullWindow.lean`).
    pub async fn fetch_within(
        &mut self,
        wanted: &mut VecDeque<Cid>,
        limit: usize,
    ) -> Result<Vec<(Cid, Vec<u8>)>> {
        let mut blocks = Vec::new();
        let mut bytes_taken = 0;
        while !wanted.is_empty() && bytes_taken < limit {
            let asked: Vec<Cid> = wanted.iter().take(MAX_NODES_PER_REQUEST).copied().collect();
            let count = asked.len();
            let mut request = ProllyNodeRequest::new(asked);
            self.signer.sign(&mut request)?;
            write_frame(&mut self.send, &encode_signed(&request)?).await?;
            let mut reply: ProllyNodeReply = self.answer(MAX_PULL_BLOCK_REPLY).await?;
            verify_signed(&self.peer, &mut reply).map_err(|error| self.unanswered(error))?;
            if reply.nodes.len() > count {
                return Err(self.unanswered("it sent more blocks than were asked for"));
            }
            if reply.nodes.is_empty() {
                wanted.pop_front();
                continue;
            }
            for (cid, bytes) in reply.nodes {
                if wanted.front() != Some(&cid) {
                    return Err(self.unanswered("it sent a block out of the order asked"));
                }
                wanted.pop_front();
                bytes_taken += bytes.len();
                blocks.push((cid, bytes.into_vec()));
            }
        }
        Ok(blocks)
    }

    /// Reads the peer's next message, of at most `limit` bytes: the request
    /// it answers says what it may carry, tree nodes ([`MAX_PULL_REPLY`]) or
    /// blocks ([`MAX_PULL_BLOCK_REPLY`]).
    async fn answer<M>(&mut self, limit: usize) -> Result<M>
    where
        M: p2p::message::SignedMessage,
    {
        let frame = read_frame(&mut self.recv, limit, PULL_MESSAGE_DEADLINE)
            .await
            .map_err(|error| self.unanswered(error))?
            .ok_or_else(|| self.unanswered("the stream ended"))?;
        decode_signed(&frame).map_err(|error| self.unanswered(error))
    }

    /// Asks for `wanted` and hands each node to `walk`, asking again for
    /// those a reply leaves out.
    async fn fetch<S>(&mut self, walk: &mut RemoteWalk<'_, S>, wanted: Vec<Hash>) -> Result<()>
    where
        S: Store,
    {
        let mut wanted = VecDeque::from(wanted);
        while !wanted.is_empty() {
            let asked: Vec<_> = wanted
                .iter()
                .take(MAX_NODES_PER_REQUEST)
                .map(node_cid)
                .collect();
            let count = asked.len();
            let mut request = ProllyNodeRequest::new(asked);
            self.signer.sign(&mut request)?;
            write_frame(&mut self.send, &encode_signed(&request)?).await?;
            let mut reply: ProllyNodeReply = self.answer(MAX_PULL_REPLY).await?;
            verify_signed(&self.peer, &mut reply).map_err(|error| self.unanswered(error))?;
            if reply.nodes.is_empty() {
                let hash = wanted.front().map(ToString::to_string).unwrap_or_default();
                return Err(Error::PullNodeMissing {
                    peer: self.peer.to_string(),
                    hash,
                });
            }
            if reply.nodes.len() > count {
                return Err(self.unanswered("it sent more nodes than were asked for"));
            }
            for (cid, bytes) in reply.nodes {
                if node_hash(&cid) != wanted.front().copied() {
                    return Err(self.unanswered("it sent a node out of the order asked"));
                }
                if let Some(hash) = wanted.pop_front() {
                    walk.accept(&hash, &bytes)
                        .map_err(|error| self.refused_node(error))?;
                    self.received += 1;
                }
            }
        }
        Ok(())
    }

    fn unanswered<R>(&self, reason: R) -> Error
    where
        R: ToString,
    {
        Error::PullUnanswered {
            peer: self.peer.to_string(),
            reason: reason.to_string(),
            cause: None,
        }
    }

    /// The pull's error for a walk error: a node the peer sent that fails the
    /// walk's checks is a bad reply like any other ([`Error::PullUnanswered`],
    /// with the check as its cause); a local error stays as it is.
    fn refused_node(&self, error: prolly::Error) -> Error {
        match error {
            prolly::Error::BadRemoteNode { .. } | prolly::Error::UnaskedNode(_) => {
                Error::PullUnanswered {
                    peer: self.peer.to_string(),
                    reason: "it sent a node that fails the walk's checks".to_owned(),
                    cause: Some(error),
                }
            }
            local => local.into(),
        }
    }
}

/// A pull's walk: the differences between the local tree and the peer's,
/// fetching the peer's nodes as the walk needs them.
pub struct PullWalk<'s, S> {
    pull: Pull,
    walk: RemoteWalk<'s, S>,
}

impl<S> PullWalk<'_, S>
where
    S: Store,
{
    /// Adds differences to `out`, as [`RemoteWalk::advance`] does (`left` the
    /// local side, `right` the peer's), fetching the nodes it waits on, until
    /// `out` holds `page` of them or a slice of work is spent, and then gives
    /// other tasks a turn. Returns `true`
    /// once every difference is out; the stream stays open for
    /// [`fetch_blocks`](Self::fetch_blocks) until [`finish`](Self::finish).
    pub async fn next(&mut self, out: &mut Vec<Difference>, page: NonZeroUsize) -> Result<bool> {
        loop {
            let progress = self
                .walk
                .advance(out, page)
                .await
                .map_err(|error| self.pull.refused_node(error))?;
            match progress {
                Progress::Done => return Ok(true),
                Progress::Page => {
                    p2p::rt::yield_now().await;
                    return Ok(false);
                }
                Progress::Nodes => {
                    let wanted = self.walk.wants();
                    if wanted.is_empty() {
                        return Err(self.pull.unanswered(
                            "the walk waits on a node it already asked for and never got",
                        ));
                    }
                    self.pull.fetch(&mut self.walk, wanted).await?;
                }
            }
        }
    }

    /// How many of the peer's nodes the pull has taken.
    pub fn nodes_received(&self) -> usize {
        self.pull.received
    }

    /// Fetches the blocks `cids` names from the peer, on the pull's stream:
    /// see [`Pull::fetch_blocks`].
    pub async fn fetch_blocks(&mut self, cids: Vec<Cid>) -> Result<Vec<(Cid, Vec<u8>)>> {
        self.pull.fetch_blocks(cids).await
    }

    /// Fetches blocks from the front of `wanted` until they reach `limit`
    /// bytes: see [`Pull::fetch_within`].
    pub async fn fetch_within(
        &mut self,
        wanted: &mut VecDeque<Cid>,
        limit: usize,
    ) -> Result<Vec<(Cid, Vec<u8>)>> {
        self.pull.fetch_within(wanted, limit).await
    }

    /// Ends the pull, letting the peer go.
    pub async fn finish(self) -> Result<()> {
        self.pull.finish().await
    }
}
