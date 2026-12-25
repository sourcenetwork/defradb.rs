---- MODULE AnnounceAudience ----
\* The story, in plain words.
\*
\* A node commits a write and announces it over gossip. To save messages it
\* usually holds the announcement for a short window (250 ms), so a burst of
\* writes to one document goes out as one. Meanwhile another peer may connect
\* and, a little later (90 to 130 ms in the run that failed), subscribe to
\* the collection. Go announces a write once, when it commits, to the peers
\* subscribed then, and never publishes it again (internal/db/p2p/p2p.go
\* SendUpdate: one PublishToTopicAsync per topic, "Retries are for
\* replicators only"; go-p2p host.go PublishToTopicAsync publishes without
\* WithRepublishing). A peer that subscribes later learns of the write only
\* through the DAG of a later update.
\*
\* A chunked collection has a second topic: the chunk collection's own
\* (`Article__body_chunk`), which the chunks are announced on. A peer hears
\* a topic only by joining it, and joining the parent does not join the
\* chunk's, so whoever subscribes to the parent must join both - the
\* pinc adapter does this by expanding the names with `with_chunk_collections`
\* (crates/surfaces/p2p-adapter/src/lib.rs). `NoChunkTopic` is the bug where
\* the chunk topic is never joined, which is pinc before this change.
\*
\* Who acts: the writer (commits, announces, retries), the other peer
\* (connects, then subscribes), and the clock (closes the window).
\*
\* What must never happen:
\*   1. a write reaches a peer that was not subscribed when it committed -
\*      INV_GoAudience;
\*   2. a write committed with no peer connected calls the broadcaster or
\*      allocates transport topics - INV_NoPeerlessPublish;
\*   3. a write is never announced - LIVE_Announced;
\*   4. a peer subscribed to a chunked collection never gets the chunks of a
\*      write it was subscribed for - LIVE_ChunkReaches.
\*
\* Correspondence with the Rust code:
\*
\*   | Model              | Rust                                                       |
\*   |--------------------|------------------------------------------------------------|
\*   | Commit             | p2p sync/coordinator/broadcast.rs                          |
\*   |                    | broadcast_local_update_with_creator, called for a write    |
\*   | SkipPeerless       | p2p sync/coordinator/broadcast.rs has_connected_peers and  |
\*   |                    | the early return Ok(BroadcastResult::NoSubscribers) before |
\*   |                    | signing or calling the broadcaster when no peer connects   |
\*   | Alone              | p2p sync/peer_state/tracker/operations.rs has_subscriber,  |
\*   |                    | for the collection (and document when enabled) topics      |
\*   | subscribedAtCommit | whether has_subscriber was true at that call               |
\*   | Hold               | p2p sync/broadcast_coalescer.rs BroadcastCoalescer::run:   |
\*   |                    | the leader waits out its window (wait_for_quiet)           |
\*   | Publish            | Broadcaster::broadcast_update_with_policy; reaches the     |
\*   |                    | peer only if subscribed by then, else InsufficientPeers    |
\*   | Retry              | db merge/broadcast_mutator/broadcast.rs                    |
\*   |                    | broadcast_with_creator publishes once: no Retry in GREEN;  |
\*   |                    | RED is the retry loop that function replaced; it reports   |
\*   |                    | Success for every no-topic-peer result, partial or both    |
\*   | Connect, Subscribe | TransportEvent PeerConnected, then PeerSubscribed          |
\*   | Subscribe (names)  | p2p-adapter lib.rs with_chunk_collections; pinc.rs         |
\*   |                    | add_collections, remove_collections: one call joins the    |
\*   |                    | parent's topic and its chunk collection's together         |
\*
\* Gaps, explained:
\*   * One write and one other peer: every write is announced on its own
\*     path. With a subscriber there at commit the write is held, and a
\*     second peer subscribing during the window also gets it; that is the
\*     coalescing window's accepted cost, and this model has no second peer.
\*   * Signing is left out. A write is signed on another thread, once it
\*     holds a publish slot (broadcast.rs publish_signed), between the look
\*     for subscribers and the publish. Usually that is about a millisecond;
\*     behind a backlog it is longer. A peer that subscribes in it gets the
\*     write. Looking again after signing would be worse: a node that only
\*     publishes learns of its subscribers from its first publish, so the
\*     rest of a burst would be dropped.
\*   * Unsubscribing and disconnecting are left out of this model: they only
\*     shrink who receives, so they cannot break INV_GoAudience. For
\*     INV_NoPeerlessPublish, Rust also re-checks `has_connected_peers` inside
\*     the coalescer leader's send closure before calling
\*     `publish_signed`, so disconnecting the last peer during
\*     the coalescing window still skips publishing.
\*   * How a publish result is classified is left out: the model has one
\*     topic and no per-topic outcome. `Broadcaster::broadcast_update_with_policy`
\*     routes to `classify_collection_only_publish` (when document topics are
\*     disabled or `doc_id` is empty) or `classify_publishes` (dual-topic).
\*     `classify_publishes` returns `NoSubscribers` when neither topic has a
\*     subscriber; returns `TopicsFull` whenever either attempted topic hits
\*     the endpoint's topic ceiling; and when only one topic has no peer and
\*     the other succeeds, returns the partial result with its
\*     `*_is_no_topic_peer` flag set. `broadcast_with_creator` reports
\*     `Success` for `NoSubscribers` and for a partial result whose flag is
\*     set, and `Failed` (plus `p2p-broadcast-dropped`) otherwise. That
\*     classification is proved in `proofs/lean/BroadcastTopics.lean` and
\*     cannot break `INV_GoAudience`.

CONSTANTS SkipWhenPeerless, SkipWhenAlone, AloneMeansUnsubscribed, RetryWhileConnected, NoChunkTopic
\* The guards. GREEN: TRUE, TRUE, TRUE, FALSE, FALSE. Each RED config flips one.

ASSUME SkipWhenPeerless \in BOOLEAN
\* TRUE: a write with no connected peer returns NoSubscribers without signing
\* or calling the broadcaster.
ASSUME SkipWhenAlone \in BOOLEAN
\* TRUE: a write with no subscriber is announced at once, not held.
ASSUME AloneMeansUnsubscribed \in BOOLEAN
\* TRUE: "alone" means no peer subscribed; FALSE: no peer connected (#2848's
\* first cut).
ASSUME RetryWhileConnected \in BOOLEAN
\* TRUE: an announcement that found no subscriber is published again while a
\* peer is connected (the db retry loop before this fix).
ASSUME NoChunkTopic \in BOOLEAN
\* TRUE: subscribing to a chunked collection joins only the parent's topic,
\* never its chunk collection's (pinc before the expansion).

VARIABLES phase, peer, subscribedAtCommit, delivered, chunkTopic, deliveredChunk, publishedPeerless
\* phase: "idle" before the write, "held" in its window, "announced" after.
\* peer: "away", "connected" (no subscription yet) or "subscribed".
\* subscribedAtCommit: whether the peer was subscribed when the write
\* committed. delivered: whether an announcement reached the peer.
\* chunkTopic: whether the peer joined the chunk collection's topic.
\* deliveredChunk: whether a chunk's announcement reached the peer.
\* publishedPeerless: whether the broadcaster was called while no peer was
\* connected.

vars == <<phase, peer, subscribedAtCommit, delivered, chunkTopic, deliveredChunk, publishedPeerless>>
\* Every variable, for the stuttering steps.

TypeOK ==
  \* Every variable holds a value of its kind.
  /\ phase \in {"idle", "held", "announced"}
  /\ peer \in {"away", "connected", "subscribed"}
  /\ subscribedAtCommit \in BOOLEAN
  /\ delivered \in BOOLEAN
  /\ chunkTopic \in BOOLEAN
  /\ deliveredChunk \in BOOLEAN
  /\ publishedPeerless \in BOOLEAN

Init ==
  \* Nothing written yet; the peer may be at any stage already.
  /\ phase = "idle"
  /\ peer \in {"away", "connected", "subscribed"}
  /\ subscribedAtCommit = FALSE
  /\ delivered = FALSE
  \* A peer already subscribed joined both topics with its one call.
  /\ chunkTopic = (peer = "subscribed" /\ ~NoChunkTopic)
  /\ deliveredChunk = FALSE
  /\ publishedPeerless = FALSE

Alone ==
  \* Whether the writer counts itself alone: no subscriber (GREEN), or no
  \* connected peer (RED).
  IF AloneMeansUnsubscribed THEN peer # "subscribed" ELSE peer = "away"

SkipPeerless ==
  \* Early return when no peer is connected: the write completes immediately
  \* with NoSubscribers without signing or calling the broadcaster.
  /\ phase' = "announced"
  /\ UNCHANGED <<delivered, deliveredChunk, publishedPeerless>>

Publish ==
  \* What an announcement does: the parent's write reaches the peer only if
  \* it is subscribed now, and the chunks reach it only if it joined their
  \* topic before their own announcement. Calling Publish while no peer is
  \* connected allocates transport topics for nobody.
  /\ phase' = "announced"
  /\ delivered' = (delivered \/ peer = "subscribed")
  /\ deliveredChunk' = (deliveredChunk \/ (peer = "subscribed" /\ chunkTopic))
  /\ publishedPeerless' = (publishedPeerless \/ peer = "away")

Commit ==
  \* The write commits. With no connected peer it returns NoSubscribers
  \* without reaching the broadcaster (RED: publishes anyway). Otherwise,
  \* alone, it is announced at once (RED: held anyway); with a subscriber it
  \* is held for the window.
  /\ phase = "idle"
  /\ subscribedAtCommit' = (peer = "subscribed")
  /\ IF SkipWhenPeerless /\ peer = "away"
     THEN SkipPeerless
     ELSE IF SkipWhenAlone /\ Alone
          THEN Publish
          ELSE /\ phase' = "held"
               /\ UNCHANGED <<delivered, deliveredChunk, publishedPeerless>>
  /\ UNCHANGED <<peer, chunkTopic>>

WindowCloses ==
  \* The window ends and the held write is announced.
  /\ phase = "held"
  /\ Publish
  /\ UNCHANGED <<peer, subscribedAtCommit, chunkTopic>>

Retry ==
  \* RED only: an announcement that reached no one is published again while
  \* a peer is connected, and reaches it once it has subscribed.
  /\ RetryWhileConnected
  /\ phase = "announced"
  /\ ~delivered
  /\ peer # "away"
  /\ Publish
  /\ UNCHANGED <<peer, subscribedAtCommit, chunkTopic>>

Connect ==
  \* The other peer connects, at any moment.
  /\ peer = "away"
  /\ peer' = "connected"
  /\ UNCHANGED <<phase, subscribedAtCommit, delivered, chunkTopic, deliveredChunk, publishedPeerless>>

Subscribe ==
  \* The connected peer subscribes to the collection, at any later moment. One
  \* call joins the parent's topic and, unless NoChunkTopic, its chunk
  \* collection's with it.
  /\ peer = "connected"
  /\ peer' = "subscribed"
  /\ chunkTopic' = ~NoChunkTopic
  /\ UNCHANGED <<phase, subscribedAtCommit, delivered, deliveredChunk, publishedPeerless>>

Next == Commit \/ WindowCloses \/ Retry \/ Connect \/ Subscribe
\* Each step is the writer's, the clock's or the peer's.

Spec == Init /\ [][Next]_vars /\ WF_vars(Commit) /\ WF_vars(WindowCloses)
\* The write commits, and its window closes.

INV_GoAudience == delivered => subscribedAtCommit
\* Promise: an announcement reaches only a peer that was subscribed when the
\* write committed, as Go's.

INV_NoPeerlessPublish == ~publishedPeerless
\* Promise: a write committed with no peer connected completes without
\* calling the broadcaster or allocating transport topics.

LIVE_Announced == <>(phase = "announced")
\* Promise: every write is announced.

LIVE_ChunkReaches ==
  \* Promise: a peer that subscribed to the chunked collection before the
  \* write was announced, and whose chunks are announced, gets the chunks.
  []( (peer = "subscribed" /\ phase = "held") =>
        <>(phase = "announced" /\ deliveredChunk) )

====
