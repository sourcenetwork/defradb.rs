//! Topic pubsub over pinc's hub broadcast: join, leave, publish, the peers of
//! a topic, and what the endpoint's topic events become.
//!
//! pinc carries topics through hubs (the relays the endpoint names), or
//! directly between connected peers when the endpoint names none. A hub
//! message is signed, and pinc verifies it before handing it on; a direct
//! message is authenticated by the peer session. Either way the origin is the
//! peer that holds the blocks a head hint names.
//!
//! What the sync engine expects of gossip (Go's gossipsub behaviour) that a hub
//! does not do by itself, and how this file matches it:
//!
//! - **JOINED and LEFT.** pinc reports a topic's members this endpoint has a
//!   session with (`NeighborUp`, `NeighborDown`), but only on a topic it
//!   joined. gossipsub tells a connected peer's subscriptions on every topic,
//!   so a node that publishes on a document topic it never subscribed to
//!   still hears who joins and leaves it. Here every publish holds its topic
//!   joined for [`FANOUT_TTL`] after it, gossipsub's fanout time: the engine
//!   hears JOINED and LEFT for it, but none of its messages.
//! - **Reach.** A hub delivers to every member of the topic, connected to its
//!   publisher or not; a gossip mesh reaches only peers it is connected to,
//!   directly or through other peers. A node with no peer session is on no
//!   mesh, so it takes nothing a hub hands it. Modeled in
//!   `proofs/tla/PincTopicDelivery.tla`.
//! - **Subscribed means reachable.** A gossipsub subscription is in the
//!   peers' view once the call returns; a pinc join returns before any hub
//!   knows of it, so a message published at once could miss the new member.
//!   A subscribe answers once a hub confirmed the topic's join
//!   (`Event::Joined`), whichever join made it, and fails after
//!   [`JOIN_WAIT`] with none: a subscription no hub holds would look
//!   installed and get nothing. A failed subscribe takes the topic back, so
//!   the coordinator's retry joins afresh and waits again. Modeled in
//!   `proofs/tla/PincJoinConfirm.tla`.
//! - **Raw topics.** A raw topic is marked raw before it is joined, so none
//!   of its messages is ever decoded as a PushLog.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::stream::{self, StreamExt};
use nuclei::sync::{OwnedSemaphorePermit, Semaphore};
use pinc::{Event, Hosted, NodeId};
use pinc_crypto::IdentityAlg;
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use p2p::error::{Error, Result};
use p2p::message::PushLogBroadcast;
use p2p::rt::oneshot;
use p2p::transport::{MessageId, PeerId, TransportEvent};

use super::addr::node_to_peer_id;
use super::command::Reply;
use super::endpoint::{Node, MAX_TOPIC_MESSAGE};
use super::services;
use super::wire::{self, pinc_error};

/// How long a waiting publish holds for a member of its topic.
const NEIGHBOR_WAIT: Duration = Duration::from_secs(10);

/// How long a subscribe waits for a hub to confirm its join.
/// Under the coordinator's subscription deadline (15 s), so a join no hub
/// confirms fails as itself, not as the coordinator's timeout.
const JOIN_WAIT: Duration = Duration::from_secs(12);

/// How long a publish keeps its topic joined, gossipsub's default
/// `fanout_ttl`.
pub(super) const FANOUT_TTL: Duration = Duration::from_secs(60);

/// The ceiling on unsubscribed topics joined for publish fanout (`ep.join`) at
/// once; scaled down to a quarter of the endpoint's configured `max_topics`
/// ([`fanout_limit`]) so fanout joins stay a small share of hub subscriptions.
/// Because `pinc-broadcast` still allocates a topic entry per published topic,
/// collection-only broadcast mode (`publish_document_topics = false`) is what
/// bounds total tracked topics.
const MAX_FANOUT: usize = 64;

/// Hub fanout join budget for an endpoint with `max_topics` slots.
/// Caps `ep.join` holds (for neighbor-join tracking) at `max_topics / 4` up to
/// [`MAX_FANOUT`], keeping at least 1 hold when `max_topics >= 2` so waiting
/// publishes (KMS) still observe neighbor joins.
pub(super) fn fanout_limit(max_topics: usize) -> usize {
    if max_topics <= 1 {
        0
    } else {
        (max_topics / 4).clamp(1, MAX_FANOUT)
    }
}

/// How many times a direct topic send is attempted in all, the first included:
/// a receiver's busy refusal is retried until they are used up.
const DIRECT_SEND_ATTEMPTS: u32 = 3;

/// Direct topic sends of one publish in flight at once, as many as a direct
/// push of an update (`direct_push::FANOUT`).
const DIRECT_FANOUT: usize = 8;

/// Counts of local topic publish failures and hubless direct retries.
#[derive(Debug, Default)]
pub(super) struct PublishCounters {
    pub(super) progress: super::topic_health::Progress,
    oversized: AtomicU64,
    failed_after_reply: AtomicU64,
    budget_refused: AtomicU64,
    busy_retried: AtomicU64,
    topics_full: AtomicU64,
}

impl PublishCounters {
    pub(super) fn snapshot(&self) -> PublishStats {
        PublishStats {
            oversized: self.oversized.load(Ordering::Relaxed),
            failed_after_reply: self.failed_after_reply.load(Ordering::Relaxed),
            budget_refused: self.budget_refused.load(Ordering::Relaxed),
            busy_retried: self.busy_retried.load(Ordering::Relaxed),
            topics_full: self.topics_full.load(Ordering::Relaxed),
        }
    }
}

/// Counts of local topic publish failures.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PublishStats {
    /// Refused, to their caller, as larger than one topic message
    /// (`MAX_TOPIC_MESSAGE`).
    pub oversized: u64,
    /// Publishes whose send failed after their caller was answered. A direct
    /// publish counts once when any peer's send ends without the peer
    /// confirming it, retries of a busy refusal spent: a refusal other than
    /// busy, a session lost, or a peer that never ended its side. A confirmed
    /// send does not acknowledge engine delivery: the receiver's subscription
    /// filter may still drop the message.
    pub failed_after_reply: u64,
    /// Hubless publishes refused, to their caller, because the outbound topic
    /// budget (`PincEndpointConfig::outbound_topic_bytes`) had no room.
    pub budget_refused: u64,
    /// Direct sends repeated after a receiver refused them busy.
    pub busy_retried: u64,
    /// Refused because the endpoint's topic table reached its ceiling.
    pub topics_full: u64,
}

/// The endpoint's room for direct topic payloads retained by hubless sends.
/// One permit per byte of a publish's fanout payload; a publish larger than
/// the whole budget takes all of it, so it still runs alone.
pub(super) struct OutboundTopicBudget {
    capacity: usize,
    room: Arc<Semaphore>,
}

impl OutboundTopicBudget {
    pub(super) fn new(bytes: usize) -> Self {
        let capacity = bytes.min(Semaphore::MAX_PERMITS.min(u32::MAX as usize));
        Self {
            capacity,
            room: Arc::new(Semaphore::new(capacity)),
        }
    }

    /// Takes room for `bytes` without waiting: a hubless publish with no room
    /// is refused instead of retaining more payloads.
    fn try_reserve(&self, bytes: usize) -> Option<OwnedSemaphorePermit> {
        if self.capacity == 0 {
            return None;
        }
        let permits = u32::try_from(bytes.clamp(1, self.capacity)).unwrap_or(u32::MAX);
        Arc::clone(&self.room).try_acquire_many_owned(permits).ok()
    }

    fn capacity(&self) -> usize {
        self.capacity
    }
}

/// A topic message sent directly to a connected peer when the node names no
/// hub. The stream authenticates the sender; the payload keeps the topic
/// envelope it would have carried through a hub.
#[derive(Serialize, Deserialize)]
pub(super) struct DirectTopicMessage {
    pub(super) topic: String,
    #[serde(with = "serde_bytes")]
    pub(super) payload: Vec<u8>,
}

impl<H> Node<H>
where
    H: Hosted + 'static,
{
    pub(super) async fn subscribe(self: &Rc<Self>, topic: String, raw: bool, reply: Reply<bool>) {
        if raw {
            self.raw_topics.borrow_mut().insert(topic.clone());
        }
        // The engine's before the join, so no event of it is taken as foreign.
        let new = self.subscribed.borrow_mut().insert(topic.clone());
        // The subscription now owns the join, so a publish's fanout hold must
        // not keep occupying the scaled fanout budget.
        let held = if new {
            self.fanout.borrow_mut().remove(&topic)
        } else {
            None
        };
        let joined = self
            .ep
            .join(topic.as_bytes(), &[])
            .await
            .map_err(|error| pinc_error("topic join", error));
        if joined.is_err() && new {
            self.subscribed.borrow_mut().remove(&topic);
            if let Some(until) = held {
                let mut fanout = self.fanout.borrow_mut();
                if !fanout.contains_key(&topic) {
                    fanout.insert(topic.clone(), until);
                }
            }
        }
        // A topic a publish holds joined may not be confirmed yet, and one a
        // failed subscribe left joined never answers again: whether the join
        // is new to pinc says nothing, only a confirmation does.
        match joined {
            Ok(_) if self.has_hubs && !self.confirmed.borrow().contains(&topic) => {
                self.answer_when_confirmed(topic, new, reply).await;
            }
            joined => {
                let _ = reply.send(joined.map(|_| new));
            }
        }
    }

    /// Answer a subscription once a hub confirms its join, or fail it after
    /// [`JOIN_WAIT`]: the command loop does not wait. With no room for the
    /// waiting task, the join is taken back and the subscribe fails now.
    async fn answer_when_confirmed(self: &Rc<Self>, topic: String, new: bool, reply: Reply<bool>) {
        let (confirmed, wait) = oneshot::channel();
        self.joining
            .borrow_mut()
            .entry(topic.clone())
            .or_default()
            .push(confirmed);
        // Shared with the task, so a refused spawn still holds the reply.
        let reply = Rc::new(Cell::new(Some(reply)));
        let node = Rc::clone(self);
        let waiting_topic = topic.clone();
        let task_reply = Rc::clone(&reply);
        let spawned = self.spawn(async move {
            let topic = waiting_topic;
            let woken = matches!(p2p::rt::time::timeout(JOIN_WAIT, wait).await, Ok(Ok(())));
            // A confirmation that landed as the wait ran out still counts.
            let answer = if woken || node.confirmed.borrow().contains(&topic) {
                Ok(new)
            } else {
                node.abandon_join(&topic).await;
                Err(Error::Transport(format!(
                    "no pinc hub confirmed the join of {topic} within {JOIN_WAIT:?}: the hubs \
                     may be unreachable, or a closed hub may not list this node (peer id {}); \
                     if so, ask its operator to list it with --member, or run the hub with --open",
                    node_to_peer_id(&node.ep.addr().node),
                )))
            };
            if let Some(reply) = task_reply.take() {
                let _ = reply.send(answer);
            }
        });
        if spawned.is_none() {
            // The refused task dropped its receiver, so abandoning the join
            // also drops this subscribe's closed sender from `joining`.
            self.abandon_join(&topic).await;
            if let Some(reply) = reply.take() {
                let _ = reply.send(Err(Error::Transport(format!(
                    "the pinc endpoint is busy: the join of {topic} was taken back"
                ))));
            }
        }
    }

    /// A hub confirmed the join of `topic`: if the topic is still joined,
    /// remember it and answer its waiting subscribes. A subscribe waiting on a
    /// topic since left fails when its wait runs out.
    fn joined(&self, topic: &str) {
        // ponytail: a confirmation of an earlier join, still queued when the
        // topic is left and joined again, counts for the new join; pinc #483
        // is the hub confirming only the subscription that asked.
        if !self.subscribed.borrow().contains(topic) && !self.fanout.borrow().contains_key(topic) {
            return;
        }
        self.confirmed.borrow_mut().insert(topic.to_owned());
        for confirmed in self.joining.borrow_mut().remove(topic).unwrap_or_default() {
            let _ = confirmed.send(());
        }
    }

    /// No hub confirmed `topic` in time: take the subscription back, and
    /// leave unless a publish holds the topic, so the retry joins afresh. A
    /// confirmation pinc dropped (`Event::Lost`) never comes again for a
    /// join that stays.
    async fn abandon_join(&self, topic: &str) {
        {
            let mut joining = self.joining.borrow_mut();
            if let Some(waiting) = joining.get_mut(topic) {
                waiting.retain(|confirmed| !confirmed.is_closed());
                if waiting.is_empty() {
                    joining.remove(topic);
                }
            }
        }
        self.subscribed.borrow_mut().remove(topic);
        if !self.fanout.borrow().contains_key(topic) {
            self.leave(topic).await;
        }
    }

    /// Leave `topic`: pinc forgets its confirmation, and so does this node.
    async fn leave(&self, topic: &str) {
        self.confirmed.borrow_mut().remove(topic);
        self.ep.leave(topic.as_bytes()).await;
    }

    /// Keep `topic` joined for [`FANOUT_TTL`] from now: a new hold joins it.
    async fn hold_fanout(&self, topic: &str) {
        if self.subscribed.borrow().contains(topic) {
            return;
        }
        let until = Instant::now() + FANOUT_TTL;
        let held = {
            let mut fanout = self.fanout.borrow_mut();
            // ponytail: past max_fanout a publish skips the hub fanout join
            // (no JOINED or LEFT for its topic) so fanout joins stay a small
            // share of max_topics; evict the oldest hold if bursts need it.
            if fanout.len() >= self.max_fanout && !fanout.contains_key(topic) {
                return;
            }
            fanout.insert(topic.to_owned(), until)
        };
        if held.is_none() {
            if let Err(error) = self.ep.join(topic.as_bytes(), &[]).await {
                debug!(topic, %error, "pinc fanout join failed");
                self.fanout.borrow_mut().remove(topic);
            }
        }
    }

    /// Leave the fanout topics whose hold ended by `now`, unless the engine
    /// subscribed to them.
    pub(super) async fn expire_fanout(&self, now: Instant) {
        let ended: Vec<String> = {
            let mut fanout = self.fanout.borrow_mut();
            let ended = fanout
                .iter()
                .filter(|(_, until)| **until <= now)
                .map(|(topic, _)| topic.clone())
                .collect::<Vec<_>>();
            for topic in &ended {
                fanout.remove(topic);
            }
            ended
        };
        for topic in ended {
            if !self.subscribed.borrow().contains(&topic) {
                self.leave(&topic).await;
            }
        }
    }

    pub(super) async fn unsubscribe(&self, topic: &str, reply: Reply<bool>) {
        let was = self.subscribed.borrow_mut().remove(topic);
        // Leave now, fanout hold or not: gossipsub tells its peers at once, so
        // a node that published to the topic still shows as LEFT. The hold
        // ends with it; the next publish holds the topic again.
        if was {
            self.fanout.borrow_mut().remove(topic);
        }
        if was || !self.fanout.borrow().contains_key(topic) {
            self.leave(topic).await;
        }
        let _ = reply.send(Ok(was));
    }

    pub(super) fn register_raw_topic(&self, topic: String) {
        self.raw_topics.borrow_mut().insert(topic);
    }

    /// Publish now, or, with `wait`, answer at once and publish from a task
    /// that first waits for a member of the topic: neither the
    /// caller nor the command loop waits on one.
    pub(super) async fn publish(
        self: &Rc<Self>,
        topic: String,
        payload: Vec<u8>,
        wait: bool,
        reply: Reply<MessageId>,
    ) {
        // A payload no hub takes fails its caller here, before a waiting
        // publish answers and the failure has nobody to reach.
        if payload.len() > MAX_TOPIC_MESSAGE {
            self.publishes.oversized.fetch_add(1, Ordering::Relaxed);
            warn!(
                topic,
                size = payload.len(),
                limit = MAX_TOPIC_MESSAGE,
                "pinc publish refused: larger than one topic message"
            );
            let _ = reply.send(Err(Error::GossipTooLarge {
                size: payload.len(),
                limit: MAX_TOPIC_MESSAGE,
            }));
            return;
        }
        if !self.has_hubs {
            if topic.len() > services::MAX_TOPIC_NAME {
                let _ = reply.send(Err(Error::TopicPublish(format!(
                    "topic name is longer than {} bytes",
                    services::MAX_TOPIC_NAME
                ))));
                return;
            }
            let peers = self.direct_peers();
            let id = self.next_message_id();
            if peers.is_empty() {
                let _ = reply.send(Ok(id));
                return;
            }
            let encoded = match wire::encode(&DirectTopicMessage {
                topic: topic.clone(),
                payload,
            }) {
                Ok(body) => body,
                Err(error) => {
                    let _ = reply.send(Err(error));
                    return;
                }
            };
            let Some(room) = self.outbound_topics.try_reserve(encoded.len()) else {
                self.publishes
                    .budget_refused
                    .fetch_add(1, Ordering::Relaxed);
                let _ = reply.send(Err(Error::TopicPublish(format!(
                    "outbound topic budget of {} bytes is full",
                    self.outbound_topics.capacity()
                ))));
                return;
            };
            let body = bytes::Bytes::from(encoded);
            let publisher = Rc::clone(self);
            let topic_for_task = topic.clone();
            let spawned = self.spawn(async move {
                if let Err(error) = publisher.publish_directly(peers, body, room).await {
                    publisher
                        .publishes
                        .failed_after_reply
                        .fetch_add(1, Ordering::Relaxed);
                    warn!(topic = topic_for_task, %error, "pinc direct publish failed after its caller was answered");
                }
            });
            let _ = reply.send(match spawned {
                Some(_) => Ok(id),
                None => Err(Error::Transport("the pinc endpoint is busy".to_owned())),
            });
            return;
        }
        // The hub tells a topic's members only to its members, so a waiting
        // publish must be on the topic to see one arrive.
        self.hold_fanout(&topic).await;
        if !wait {
            let _ = reply.send(self.publish_now(&topic, &payload, None).await);
            return;
        }
        let publisher = Rc::clone(self);
        let spawned = self.spawn(async move {
            let waited = publisher
                .publish_now(&topic, &payload, Some(NEIGHBOR_WAIT))
                .await;
            // No member showed up in time: hand it to the hub anyway.
            let result = match waited {
                Err(Error::ConnectionTimeout(_)) => {
                    publisher.publish_now(&topic, &payload, None).await
                }
                result => result,
            };
            if let Err(error) = result {
                publisher
                    .publishes
                    .failed_after_reply
                    .fetch_add(1, Ordering::Relaxed);
                warn!(topic, %error, "pinc waiting publish failed after its caller was answered");
            }
        });
        let _ = reply.send(match spawned {
            Some(_) => Ok(self.next_message_id()),
            None => Err(Error::Transport("the pinc endpoint is busy".to_owned())),
        });
    }

    async fn publish_now(
        &self,
        topic: &str,
        payload: &[u8],
        wait: Option<Duration>,
    ) -> Result<MessageId> {
        match self.ep.publish(topic.as_bytes(), payload, wait).await {
            Ok(id) => Ok(MessageId::new(hex::encode(id))),
            Err(error) if error.kind() == pinc::ErrorKind::TimedOut => {
                Err(Error::ConnectionTimeout(topic.to_owned()))
            }
            Err(error) => {
                let mapped = pinc_error("topic publish", error);
                if mapped.is_topics_full() {
                    self.publishes.topics_full.fetch_add(1, Ordering::Relaxed);
                }
                Err(mapped)
            }
        }
    }

    pub(super) fn topic_peers(&self, topic: &str) -> Vec<PeerId> {
        if !self.has_hubs {
            return self.direct_peers();
        }
        self.ep
            .neighbors(topic.as_bytes())
            .iter()
            .map(node_to_peer_id)
            .collect()
    }

    /// Whether a publish now is sent to anyone: always to a hub, which knows
    /// the topic's members, and to connected peers without one.
    pub(super) fn publish_reaches(&self) -> bool {
        self.has_hubs || !self.peers.borrow().is_empty()
    }

    /// Hubless delivery has no remote subscription state: every connected
    /// peer is a candidate and the receiver applies its own topic filter.
    fn direct_peers(&self) -> Vec<PeerId> {
        self.peers.borrow().keys().map(node_to_peer_id).collect()
    }

    async fn publish_directly(
        self: &Rc<Self>,
        peers: Vec<PeerId>,
        body: bytes::Bytes,
        _room: OwnedSemaphorePermit,
    ) -> Result<()> {
        let sends = peers.into_iter().map(|peer| {
            let publisher = Rc::clone(self);
            let body = body.clone();
            async move {
                publisher
                    .tell_peer(&peer, &body)
                    .await
                    .err()
                    .map(|error| format!("{peer}: {error}"))
            }
        });
        let failed: Vec<String> = stream::iter(sends)
            .buffer_unordered(DIRECT_FANOUT)
            .filter_map(std::future::ready)
            .collect()
            .await;
        if failed.is_empty() {
            return Ok(());
        }
        Err(Error::TopicPublish(format!(
            "direct topic publish failed for {} peer(s): {}",
            failed.len(),
            failed.join("; ")
        )))
    }

    /// Send `body` to `peer` over the session this node holds with it, on a
    /// fresh stream per attempt. A receiver's busy refusal is retried after the
    /// shared capacity cooldown (`p2p::sync::capacity_cooldown`); any other
    /// failure ends the send.
    async fn tell_peer(self: &Rc<Self>, peer: &PeerId, body: &[u8]) -> Result<()> {
        let mut attempt = 1;
        loop {
            match self
                .tell_on_session(peer, services::STREAM_GOSSIP, body)
                .await
            {
                Err(error) if is_busy_refusal(&error) && attempt < DIRECT_SEND_ATTEMPTS => {
                    self.publishes.busy_retried.fetch_add(1, Ordering::Relaxed);
                    p2p::rt::time::sleep(p2p::sync::capacity_cooldown(
                        self.direct_send_retry_base,
                        attempt,
                        peer.as_str(),
                    ))
                    .await;
                    attempt += 1;
                }
                result => return result,
            }
        }
    }

    /// Turn the endpoint's topic events into transport events until it stops.
    /// This is the endpoint's one reader of them.
    pub(super) async fn topic_events(self: Rc<Self>) {
        use super::topic_health::{ExitGuard, PULSE};
        use futures::FutureExt;

        let progress = &self.publishes.progress;
        let _exit = ExitGuard(progress);
        let tick = p2p::rt::time::sleep(PULSE).fuse();
        futures::pin_mut!(tick);
        loop {
            progress.pulse();
            let next = self.ep.event().fuse();
            futures::pin_mut!(next);
            let event = loop {
                futures::select! {
                    event = next => break event,
                    () = tick => {
                        progress.pulse();
                        tick.set(p2p::rt::time::sleep(PULSE).fuse());
                    }
                }
            };
            let Some(event) = event else { break };
            // Messages only of a topic the engine subscribed to: not one held
            // only for its publishes, nor one left while its events queued.
            // Who joins and leaves, of either.
            let foreign = match &event {
                Event::NeighborUp { topic, .. } | Event::NeighborDown { topic, .. } => {
                    let topic = topic_name(topic);
                    !self.subscribed.borrow().contains(&topic)
                        && !self.fanout.borrow().contains_key(&topic)
                }
                Event::Message { topic, .. } => !self
                    .subscribed
                    .borrow()
                    .contains(topic_name(topic).as_str()),
                Event::Lost { .. }
                | Event::Missed { .. }
                | Event::Joined { .. }
                | Event::HubFull { .. }
                | Event::AdjacencyShort { .. }
                | Event::ReachRefused { .. }
                | Event::ReachClosed
                | Event::ReachOpened => false,
            };
            if foreign {
                continue;
            }
            let event = match event {
                Event::NeighborUp { topic, peer } => TransportEvent::PeerSubscribed {
                    peer_id: node_to_peer_id(&peer),
                    topic: topic_name(&topic),
                },
                Event::NeighborDown { topic, peer } => TransportEvent::PeerUnsubscribed {
                    peer_id: node_to_peer_id(&peer),
                    topic: topic_name(&topic),
                },
                Event::Message {
                    topic,
                    origin,
                    hop,
                    payload,
                    ..
                } => match self.delivery(topic_name(&topic), origin, &hop, payload) {
                    Some(event) => event,
                    None => continue,
                },
                Event::Lost { count } => {
                    warn!(count, "pinc topic events were dropped: the queue was full");
                    continue;
                }
                Event::Missed { topic, hub } => {
                    let topic = topic_name(&topic);
                    let hub = node_to_peer_id(&hub);
                    warn!(%topic, %hub, "a pinc hub says messages of a topic may be missing");
                    TransportEvent::TopicMissed { topic, hub }
                }
                Event::Joined { topic, .. } => {
                    self.joined(&topic_name(&topic));
                    continue;
                }
                Event::HubFull {
                    topic,
                    hub,
                    message: Some(_),
                } => {
                    warn!(topic = %topic_name(&topic), hub = %node_to_peer_id(&hub), "no pinc hub could hold a publish; it is not sent again");
                    continue;
                }
                Event::HubFull {
                    topic,
                    hub,
                    message: None,
                } => {
                    warn!(topic = %topic_name(&topic), hub = %node_to_peer_id(&hub), "a pinc hub cannot hold this node's subscription yet; the join is retried");
                    continue;
                }
                Event::AdjacencyShort { sessions, named } => {
                    warn!(
                        sessions,
                        ?named,
                        "pinc hubs were told only some of this node's peers"
                    );
                    continue;
                }
                Event::ReachRefused { node } => {
                    warn!(peer_id = %node_to_peer_id(&node), "pinc hub adjacency table full: a peer's record was refused");
                    continue;
                }
                Event::ReachClosed => {
                    warn!("pinc hub adjacency table closed");
                    continue;
                }
                Event::ReachOpened => {
                    debug!("pinc hub adjacency table opened again");
                    continue;
                }
            };
            if self.events.send(event).await.is_err() {
                debug!("Event channel closed, pinc topic events stop");
                return;
            }
        }
    }

    /// The transport event a message becomes, or `None` when it is not
    /// delivered.
    pub(super) fn delivery(
        &self,
        topic: String,
        origin: NodeId,
        hop: &NodeId,
        payload: Vec<u8>,
    ) -> Option<EventOut> {
        // ponytail: "on a mesh" is "holds a peer session"; two meshes that
        // share a hub still hear each other. Exact reach needs the hub to know
        // who is connected to whom (pinc facade gap).
        if self.peers.borrow().is_empty() {
            debug!(topic, "pinc topic message dropped: this node has no peer");
            return None;
        }
        let origin_id = node_to_peer_id(&origin);
        let message_id = self.next_message_id();
        if self.raw_topics.borrow().contains(&topic) {
            if self.ep.is_revoked(&origin) {
                debug!(topic, %origin_id, "pinc raw topic message dropped: its origin is revoked");
                return None;
            }
            return Some(TransportEvent::GossipRawMessage {
                propagation_source: node_to_peer_id(hop),
                source: origin_id,
                message_id,
                topic,
                data: payload,
            });
        }
        let (mut broadcast, _) = PushLogBroadcast::decode_gossip_payload(&payload)
            .inspect_err(|error| record_decode_failure(&origin_id, &topic, &payload, error))
            .ok()?;
        authenticate_origin(&mut broadcast, &origin_id)
            .inspect_err(|error| {
                warn!(peer_id = %origin_id, topic, %error, "dropping pinc head hint with an unauthenticated origin");
            })
            .ok()?;
        Some(TransportEvent::GossipMessage {
            propagation_source: origin_id,
            message_id,
            topic,
            message: broadcast,
        })
    }
}

type EventOut = super::command::EventOut;

fn topic_name(topic: &[u8]) -> String {
    String::from_utf8_lossy(topic).into_owned()
}

/// A receiver refusal the sender can retry: its inbound budget or stream limit
/// was busy when the direct topic stream arrived.
fn is_busy_refusal(error: &Error) -> bool {
    matches!(error, Error::StreamReset(code) if *code == super::serve::RESET_BUSY)
}

/// pinc verified `publisher`'s signature over the payload, or its direct peer
/// session authenticated it, so it is the provider. A payload that names
/// another origin must carry that origin's signature.
fn authenticate_origin(broadcast: &mut PushLogBroadcast, publisher: &PeerId) -> Result<()> {
    let origin = match (
        broadcast.source_peer_id.clone(),
        broadcast.origin_signature.as_deref(),
        broadcast.source_public_key.as_deref(),
    ) {
        (Some(claimed), Some(signature), public_key) if claimed != publisher.as_str() => {
            verify_origin(
                &claimed,
                public_key,
                signature,
                &broadcast.origin_signing_bytes()?,
            )?;
            claimed
        }
        (None, Some(_), _) => return Err(Error::InvalidSignature),
        _ => publisher.to_string(),
    };
    broadcast.source_peer_id = Some(origin.clone());
    broadcast.authenticate_origin_peer(origin);
    broadcast.authenticate_source_peer(publisher.to_string());
    Ok(())
}

fn verify_origin(
    claimed: &str,
    public_key: Option<&[u8]>,
    signature: &[u8],
    signed: &[u8],
) -> Result<()> {
    let node = pinc::node_from_str(claimed)
        .map_err(|_| Error::InvalidPeerId(format!("not a pinc peer id: {claimed}")))?;
    let public_key = match public_key {
        Some(public_key) => public_key,
        None if node.alg == IdentityAlg::Ed25519 => &node.bytes,
        None => {
            return Err(Error::PublicKeyDecode(format!(
                "origin {claimed} requires a source public key"
            )));
        }
    };
    pinc_crypto::identity::verify_node(&node, public_key, signed, signature)
        .map_err(|_| Error::InvalidSignature)
}

/// Count a head hint that did not decode, keep a sample of it for the sync
/// diagnostics, and warn on the first and every doubling after.
fn record_decode_failure(origin: &PeerId, topic: &str, payload: &[u8], error: &p2p::Error) {
    let info = PushLogBroadcast::inspect_gossip_payload(payload);
    let count =
        p2p::sync::record_gossip_decode_failure_sample(p2p::sync::GossipDecodeFailureSample {
            peer_id: origin.to_string(),
            topic: topic.to_owned(),
            message_size: payload.len(),
            error: error.to_string(),
            payload_fingerprint: info.payload_fingerprint,
            payload_shape_hint: info.payload_shape_hint,
            occurrences: 0,
        });
    if count.is_power_of_two() {
        warn!(peer_id = %origin, topic, message_size = payload.len(), total_failures = count, %error, "undecodable pinc head hint");
    } else {
        debug!(peer_id = %origin, topic, total_failures = count, %error, "undecodable pinc head hint");
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use ed25519_dalek::Signer as _;
    use pinc_crypto::{IdentityAlg, Keypair};

    use super::authenticate_origin;
    use p2p::message::PushLogBroadcast;
    use p2p::transport::PeerId;

    fn signed_origin() -> (Keypair, PushLogBroadcast) {
        let seed = crate::identity::hybrid_seed(&crate::PeerSeeds::from_arrays([3; 32], [4; 32]));
        let key = Keypair::from_seed(IdentityAlg::Hybrid, seed.as_slice()).unwrap();
        let mut public_key = vec![0; IdentityAlg::Hybrid.public_key_len()];
        let len = key.public_key(&mut public_key).unwrap();
        public_key.truncate(len);
        let mut broadcast = PushLogBroadcast::new(
            "doc".into(),
            Bytes::from_static(&[1]),
            "collection".into(),
            "creator".into(),
            Bytes::from_static(&[2]),
        );
        broadcast.source_peer_id = Some(pinc::node_to_string(&key.node_id()));
        broadcast.source_public_key = Some(public_key);
        let bytes = broadcast.origin_signing_bytes().unwrap();
        let mut signature = vec![0; IdentityAlg::Hybrid.signature_len()];
        let len = key.sign(&bytes, &mut signature).unwrap();
        signature.truncate(len);
        broadcast.origin_signature = Some(signature);
        (key, broadcast)
    }

    #[test]
    fn a_relayed_hybrid_origin_signature_verifies() {
        let (_origin, mut broadcast) = signed_origin();
        authenticate_origin(&mut broadcast, &PeerId::new("peer".into())).unwrap();
    }

    #[test]
    fn a_relayed_hybrid_origin_signature_with_an_invalid_half_is_refused() {
        for half in [0, IdentityAlg::Hybrid.signature_len() - 1] {
            let (_origin, mut broadcast) = signed_origin();
            broadcast.origin_signature.as_mut().unwrap()[half] ^= 1;
            assert!(authenticate_origin(&mut broadcast, &PeerId::new("peer".into())).is_err());
        }
    }

    #[test]
    fn a_relayed_hybrid_origin_without_a_public_key_is_refused_as_missing_its_key() {
        let (_origin, mut broadcast) = signed_origin();
        broadcast.source_public_key = None;
        assert!(matches!(
            authenticate_origin(&mut broadcast, &PeerId::new("peer".into())),
            Err(p2p::Error::PublicKeyDecode(_))
        ));
    }

    #[test]
    fn fanout_limit_scales_with_max_topics_and_caps_at_max_fanout() {
        assert_eq!(super::fanout_limit(1), 0);
        assert_eq!(super::fanout_limit(2), 1);
        assert_eq!(super::fanout_limit(3), 1);
        assert_eq!(super::fanout_limit(4), 1);
        assert_eq!(super::fanout_limit(8), 2);
        assert_eq!(super::fanout_limit(32), 8);
        assert_eq!(super::fanout_limit(256), super::MAX_FANOUT);
        assert_eq!(super::fanout_limit(4096), super::MAX_FANOUT);
    }

    #[test]
    fn a_relayed_legacy_ed25519_origin_without_a_public_key_still_verifies() {
        let key = ed25519_dalek::SigningKey::from_bytes(&[5; 32]);
        let mut broadcast = PushLogBroadcast::new(
            "doc".into(),
            Bytes::from_static(&[1]),
            "collection".into(),
            "creator".into(),
            Bytes::from_static(&[2]),
        );
        broadcast.source_peer_id = Some(hex::encode(key.verifying_key().to_bytes()));
        let bytes = broadcast.origin_signing_bytes().unwrap();
        broadcast.origin_signature = Some(key.sign(&bytes).to_bytes().to_vec());

        authenticate_origin(&mut broadcast, &PeerId::new("peer".into())).unwrap();
    }
}

#[cfg(test)]
mod budget_tests {
    use super::OutboundTopicBudget;

    #[test]
    fn the_budget_counts_each_payload_byte_until_its_permit_is_dropped() {
        let budget = OutboundTopicBudget::new(100);
        let first = budget.try_reserve(60).expect("60 of 100 bytes fit");
        assert!(budget.try_reserve(60).is_none(), "60 more bytes do not fit");
        let second = budget.try_reserve(40).expect("the last 40 bytes fit");
        assert!(budget.try_reserve(1).is_none(), "the budget is spent");
        drop(first);
        let third = budget
            .try_reserve(60)
            .expect("a dropped permit gives its bytes back");
        drop((second, third));
        assert_eq!(budget.room.available_permits(), 100);
    }

    #[test]
    fn a_payload_over_the_whole_budget_runs_alone() {
        let budget = OutboundTopicBudget::new(100);
        let alone = budget
            .try_reserve(1000)
            .expect("an idle budget takes it whole");
        assert!(
            budget.try_reserve(1).is_none(),
            "it holds all of the budget"
        );
        drop(alone);
        let held = budget.try_reserve(1).expect("room again");
        assert!(
            budget.try_reserve(1000).is_none(),
            "not while another holds room"
        );
        drop(held);
    }

    #[test]
    fn a_budget_of_no_bytes_takes_nothing() {
        let budget = OutboundTopicBudget::new(0);
        assert!(budget.try_reserve(0).is_none());
        assert!(budget.try_reserve(1).is_none());
        assert_eq!(budget.capacity(), 0);
    }
}
