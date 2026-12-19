# Survey: `crates/database/pinc/` (defra-pinc)

## Purpose
DefraDB's one P2P transport: `P2PTransport` over a pinc endpoint (the crates.io `pinc`
library). It derives a hybrid Ed25519 + ML-DSA-65 identity from the node's Ed25519 seed,
dials by address or by a peer id seen before, every request service with its reply on the request's own stream, CAR
fetches, urgency by service class, admission and revocation,
peer exchange, and topic pubsub (gossip head hints and the raw KMS topics) through the
hubs the node names. `PincTransport` is the `Send` facade the engine holds; one endpoint
task owns the `!Send` endpoint on one edge thread and is reached over a bounded command
queue. The adapter side (`PincP2PAdapter`, `PincPeer`) lives in `defra-p2p-adapter`.

## State machines
- **Reply bridge** (`token.rs`, `reply_table.rs`, `endpoint.rs`): an inbound request
  hands the engine a `Send` token mapped to the request's `!Send` stream; each stream
  gets one answer, the table is bounded and swept, a dropped token resets its stream.
  (modeled)
- **Inbound admission** (`serve.rs`, `inbound_budget.rs`, `stream_protocols.rs`,
  `protocol_stream.rs`, `stream_open.rs`): per-priority byte budgets taken before a body
  is read, a per-peer share, read deadlines, embedder stream protocols. (modeled)
- **Topics** (`topics.rs`, `hub.rs`): join with hub confirmation, fanout hold after an
  unsubscribe, what reaches the engine, missed-topic resync. (modeled)
- **Dial and peer exchange** (`endpoint.rs`, `exchange.rs`, `directory.rs`): a dial
  counts a peer only once it answered; peers of a peer connect; signed records are kept
  so a peer seen once can be dialed by id. (modeled)
- **Sticky disconnect** (`disconnect_gate.rs`): a deliberate disconnect blocks the peer
  both ways until an explicit connect lifts it; the gate is a bounded FIFO. (modeled)
- **Fetch stats** (`fetch_stats.rs`): per-peer rolling CAR-fetch speed and reliability
  that DAG fetches rank providers by. (modeled, Lean)
- **Hybrid peer identity** (`identity.rs`, `serve.rs`, `topics.rs`): a stored seed
  deterministically names a tagged hybrid node ID; hybrid request and relayed-origin
  signatures are accepted only when both halves and the key binding verify, while a
  relayed legacy Ed25519 origin uses its untagged node ID as the key. (modeled, Lean)
- **Admission gate** (`admission.rs`, `endpoint.rs`): the allowlist is pinc's access hook, and
  pinc's revoked set (`Endpoint::revoke`, `unrevoke`, `is_revoked`, `admission_changed`,
  `close_peer`, `admit`) is checked first in both directions. defra-pinc's private
  `Node::allow` and `Node::deny` apply the gate, reached through
  `PincTransport::allow_peer` / `deny_peer` (`Command::AllowPeer` / `DenyPeer`). Their
  callers are `Node::allow_p2p_peer` / `Node::deny_p2p_peer` and `p2p-adapter`'s
  `peer::allow_peer` / `peer::deny_peer`, which the C exports `defra_p2p_allow_peer` /
  `defra_p2p_deny_peer` call, so an edge adds a caller and no state. No HTTP route and no
  CLI command reaches them: those connect and disconnect (`P2POperations::disconnect_peer`),
  they do not admit or revoke.
  NOT modeled; `PincStickyDisconnect.tla` and `DisconnectGate` model the separate
  `DisconnectGate` bar that `Node::hang_up` keeps, `PincRevocationIsolation.tla` models
  that disconnects, reconnects and evictions do not change pinc's revoked set, and
  `PincExplicitAdmission.tla` models the admitted-dial barrier, not the gate's allowlist
  and revoked-set refusal in both directions.
- **Direct push** (`direct_push.rs`): an update too large for a topic message goes to
  every connected peer as a signed PushLog request. Routing only.
- **Framing, addresses, seed** (`wire.rs`, `addr.rs`, `seed.rs`, `services.rs`):
  length-prefixed CBOR, peer-id/address text forms, the key file, ALPN and stream tags.
  Plumbing; unit-tested.

## Candidates

| name | kind | property | already-modeled | priority |
|---|---|---|---|---|
| reply bridge | TLA+ + Lean | one answer per stream, bounded table, dropped token resets | yes — `PincReplyBridge.tla`, `PincReplyTable` | n/a |
| hybrid peer identity | TLA+ + Lean | hybrid needs both halves and a bound key, legacy Ed25519 uses its id, seed-to-identity deterministic | yes — `PincHybridIdentity.tla`, `PincHybridIdentity` | n/a |
| inbound admission | TLA+ + Lean | resident bytes within budget, per-peer share, waits end | yes — `InboundAdmission.tla`, `EmbedderStream.tla`, `EmbedderStreamOpen.tla`, `StreamProtocols`, `ByteBudget` | n/a |
| topic delivery and join | TLA+ | only mesh members get a message, raw topics never decoded, subscribe answers only while a hub holds the join | yes — `PincTopicDelivery.tla`, `PincJoinConfirm.tla`, `MissedTopicResync.tla` | n/a |
| dial answered / peer exchange | TLA+ | no push to an unanswered peer; peers of a node meet and keep records | yes — `PincDialAnswered.tla`, `PincPeerExchange.tla` | n/a |
| sticky disconnect | TLA+ + Lean | no link between a blocked pair until an explicit connect | yes — `PincStickyDisconnect.tla`, `DisconnectGate` | n/a |
| fetch stats | Lean | ratios stay ratios, counters never overflow | yes — `FetchStats` | n/a |
| request timeout | TLA+ | an unanswered request is retired | yes — `P2PDelivery.tla` (`RetireTimedOut`) | n/a |
| admission gate | TLA+ | a revoked peer is refused in both directions whatever the allowlist says, until a lift | no — `PincRevocationIsolation.tla` covers disconnect/connect/eviction isolation from operator bars, not the gate's refusal or allowlist | low (in #3630) |

Open follow-ups on these models are tracked in #3630.

## Verdict
**Model-worthy, and modeled.** The transport's concurrent state (the reply bridge across
the `!Send` boundary, inbound budgets, topic joins and delivery, dials, peer exchange,
sticky disconnects) is covered by the pinc TLA+ slices and Lean tables listed above. The
admission gate is a two-check guard evaluated on one thread; a model would add little
over its unit and integration tests (`src/tests/allowlist.rs`). Framing, address and seed
handling is plumbing.
