# Transports and the peer

defradb.rs speaks one P2P transport, [pinc](https://github.com/sourcenetwork/pinc), in
its own crate (`crates/database/pinc`). The sync engine it drives lives in
`crates/database/p2p`. Go DefraDB nodes speak libp2p instead, which pinc does not, so a
Go node and a Rust node cannot connect and documents do not replicate between them. Peer
info and active peers list pinc addresses (`<peer id>@<ip>:<port>`), not Go's
multiaddrs (`/ip4/<ip>/tcp/<port>/p2p/<peer id>`).

- **Direct connections (pinc's own encrypted transport over UDP)**: every Defra protocol, embedder stream
  protocols included, is a tagged stream on one connection per peer. One endpoint task
  owns all pinc state and is commanded over a bounded channel
  ([`crates/database/pinc/src/endpoint.rs`](https://github.com/sourcenetwork/defradb.rs/blob/main/crates/database/pinc/src/endpoint.rs));
  it runs on one edge thread over a nuclei UDP socket.
- **Topics through hubs**: gossip head hints and the KMS key exchange are published on
  topics that hubs carry to every node that joined them
  ([`crates/database/pinc/src/topics.rs`](https://github.com/sourcenetwork/defradb.rs/blob/main/crates/database/pinc/src/topics.rs)).
  A node names its hubs (`net.pinc_hubs`); `defradb hub` runs one. A node that names
  none publishes topic messages directly to every connected peer, whose subscription
  filter decides whether the topic reaches its engine. Publishing to connected
  non-subscribers is accepted for this version; hubless topic peer listings report
  connected peers rather than subscribers, so `wait_for_subscriber` can wake before a
  subscriber joins. The KMS republishes during its five-second response window;
  a key holder joining after that window does not rescue the attempt, which can
  return `KeyUnavailable`. Mixed hubless and
  hub-backed pairs are unsupported and replies can flow only one way. A node takes a
  hub's message only while it holds a session with some peer. A topic message is at
  most 64 KiB: an update
  announcement over that goes to every connected peer as a direct PushLog request
  instead, a larger raw publish fails with `GossipTooLarge` before anything is sent, and
  the KMS splits its key requests so that each request and its reply fit (459 keys a
  request).
- **Relay through a hub**: `defradb hub --relay` (off by default) also relays sessions
  between its members, so two nodes behind NATs reach each other by peer id alone,
  without knowing each other's address, until a direct path works. It relays over UDP
  only unless the hub serves stream carriers: `--ws <addr>` takes WebSocket carriers and
  `--tcp <addr>` plain TCP ones (both imply `--relay`), and a node naming the hub's
  `ws://`, `wss://` or `tcp://` ticket reaches it with no UDP path at all.
- **Hub members**: a hub admits only the nodes it lists with `--member <peer-id>`
  (repeatable); with none listed it admits no one and warns at start. `--open` admits
  every node, as every hub did before members existed. A node the hub does not list
  gets no session with it: none of the hub's topics and none of its relaying.
  `defradb hub --diagnostics` (off by default; `127.0.0.1:9173` with no address) serves
  how often the hub refused each peer at `GET /api/v1/hub/stats`, as JSON.
- **Peer exchange**: a node hands each new peer the peers it is connected to, so peers of
  a peer connect ([`crates/database/pinc/src/exchange.rs`](https://github.com/sourcenetwork/defradb.rs/blob/main/crates/database/pinc/src/exchange.rs)).

The adapter surface (`crates/surfaces/p2p-adapter`) wraps the peer for the CLI, the
embedded node and the FFI. All P2P runs on the edge runtime
([`crates/entry-points/defra-node/src/pinc_runtime.rs`](https://github.com/sourcenetwork/defradb.rs/blob/main/crates/entry-points/defra-node/src/pinc_runtime.rs)).
The browser client runs no P2P.

## Binding and addresses

`defradb start` binds `net.pinc_bind_addr`, `127.0.0.1` when unset, on
`net.pinc_bind_port` (9171, Go's port, when unset, so a restarted node comes back on the
address its peers hold; `0` lets the OS pick a port, which may change on each start). Bound where
other hosts can reach it with an empty `net.pinc_allowed_peers`, it logs a warning: any
peer may connect. An embedder (`defra-node`, the FFI) that names no bind binds
`127.0.0.1` on a port the OS picks, as a process may run more than one; it names
`0.0.0.0:<port>` to listen on every interface.

A node bound on a wildcard address lists one address per interface, never loopback or
IPv6 link-local. The addresses in `net.pinc_public_addrs` (`--pinc-public-addrs`; for a
hub, `--public-addr`), such as a public address in front of a NAT, are listed first.
A hub on a wildcard bind with no address to list fails to start.

A node holds at most `net.pinc_max_connections` (`--pinc-max-connections`; the FFI's
`pinc_max_connections`; 64 by default) established sessions with peers. pinc's session
table, which the hubs share, holds the power of two at or above it, about 360 KiB reserved
per slot at start. A peer past either is refused, and no open session is closed to make
room. pinc checks the limit when a dial starts and when an incoming handshake ends, not
when a dial completes, so racing dials can go past it, up to the table
([pinc#786](https://github.com/sourcenetwork/pinc/issues/786)). With P2P off the setting
is not checked, like the other pinc settings.

What one peer may use of a node's API over P2P (`/defra/rpc/0.1`) is bounded by six
`net` settings, each at least 1; 0 is refused at start and does not mean no limit.
Each has a `defradb start` flag and an environment variable of the same name in
capitals, such as `DEFRA_P2P_RPC_MAX_CALLS_PER_PEER`:

| Key | Flag | Default |
| --- | --- | --- |
| `p2p_rpc_max_calls_per_peer` | `--p2p-rpc-max-calls-per-peer` | 32 |
| `p2p_rpc_max_streams_per_peer` | `--p2p-rpc-max-streams-per-peer` | 16 |
| `p2p_rpc_max_transactions_per_peer` | `--p2p-rpc-max-transactions-per-peer` | 32 |
| `p2p_rpc_max_signing_per_peer` | `--p2p-rpc-max-signing-per-peer` | 4 |
| `p2p_rpc_max_backups_per_peer` | `--p2p-rpc-max-backups-per-peer` | 2 |
| `p2p_rpc_max_list_items` | `--p2p-rpc-max-list-items` | 10000 |

The totals over all peers are fixed: 1024 calls, 1024 streams, 1024 transactions, 32
signing sessions and 8 backups. A per-peer value above its total stops the node from
starting, and the error names both. A call that lists more than
`p2p_rpc_max_list_items` items is refused with status 400 before anything runs. A
backup is a block export, a block import or the creation of a store backup; one past
its limit is refused with status 503. A peer's incremental block export spools its
parent chain up to `api.max_backup_size`, or 16 GiB when that is not set; each running
incremental export can use up to that, so 8 at once can need 8 times as much disk, and
`api.max_backup_size` lowers it. A per-peer value equal to its total lets one peer take
all of it. One connection carries at most 100 streams of every kind together, so a peer
reaches more than that only over several connections.

A block sync (a CAR fetch) waits `block_sync_timeout` (30 s by default; the FFI's
`p2p_block_sync_timeout_ms`) for a provider's blocks.

An embedder stream protocol's stream is reset with code 7 at its deadline, even when the
handler's last write is blocked on an opener that stopped reading, and even while the
handler is stuck in synchronous code; the handler is stopped at its next `.await`.
A handler that returns stops the stream with code 8 instead: an opener's finish holds
on code 8 and fails on code 7, so an upload the deadline cut does not read as delivered.
An open refused as busy writes nothing, so a retried open runs its handler once.

A handler runs on a task of the edge runtime's pool, off the endpoint's thread that
carries every connection of the node, and talks to its stream through bounded channels.
A handler that blocks stalls only its own stream and holds one pool thread until it
yields, so blocking or CPU-heavy work still belongs on a worker; database work goes
through the node's request path (`Node::execute_request`). Each poll's hold time is
recorded in the `defradb.pinc.stream.handler.hold` histogram.

## Peer identity

A node has one peer key in two independent halves, both from the keyring: an Ed25519 key
(name `peer-key`) and an ML-DSA-65 seed (name `peer-key-ml-dsa`). The two are the pinc
identity: changing either changes the peer id. A peer is addressed as `<peer id>@<udp address>`. pinc's handshake
authenticates the connection; on top of it, an optional Defra identity challenge binds
the peer's Defra DID to the connection. An FFI node keeps its peer key in its store, so
a node reopened on the same store keeps its peer id.

## The read gate

Replication carries data across a trust boundary, and gated access applies the same
ACP read rules as a local query before a block is served
([`crates/surfaces/p2p-adapter/src/read_gate.rs`](https://github.com/sourcenetwork/defradb.rs/blob/main/crates/surfaces/p2p-adapter/src/read_gate.rs), [`crates/database/db/src/block/verify.rs`](https://github.com/sourcenetwork/defradb.rs/blob/main/crates/database/db/src/block/verify.rs)). A
replicator registered for a collection without filters receives it; a filtered
replicator's access is checked against its filters. A peer with a connection is not a
peer with permission where the gate applies: document-level ACP remains the
authoritative boundary, and replicated blocks are checked (CID integrity, attached
signatures) before merge.

> **Why one endpoint task.** A shared socket must have one owner. Endpoint state
> scattered across tasks (each subsystem dialing its own connections) produces
> connection sprawl, races on migration, and no place to enforce admission. One task,
> one channel, one admission policy: the same ownership rule as the worker pool, at
> the network boundary.
