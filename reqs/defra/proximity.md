# `defra.proximity`: Nodes near each other connect over local links

- **Parents:** ["defra"]

An application embedding a node can hand it local links: byte channels to nearby devices that the application's platform layer opens, such as Bluetooth LE L2CAP channels on a phone. The application reports what its radio discovers and moves bytes; the node decides which discovered peers to open links to, and runs pinc over each link as one more path to that peer. Everything above pinc (the handshake, admission, replicators, document sync, signed pushes, ACP) works over a link as it does over UDP. Two nodes with no network between them replicate through explicit replicators. It is an embedder API (the in-process node and the C API) with no HTTP, CLI or Go surface, so its scenarios run under the in-process client, over an in-memory link host that stands in for the radio.

# `defra.proximity.identity`: A local link proves the endpoint's complete peer identity

- **Parents:** ["defra.proximity"]

The identity proved over a local link is the same identity the endpoint advertises over UDP. For a hybrid identity the hello names its algorithm and node ID; the proof carries the full public key and both signatures. The receiver binds that key to the claimed node ID and verifies both signature halves over both nonces and both complete node IDs, including their algorithms, in opener-first order. A wrong key, either invalid signature half, a changed algorithm, or a truncated or oversized proof never makes a link ready. Legacy Ed25519 hello and proof encodings remain unchanged.

# `defra.proximity.configuration`: A node takes a link host only with a transport that can use it

- **Parents:** ["defra.proximity"]

A node given a link host and no P2P transport fails to build with `local links require a P2P transport`. The most links open at once is 1 to 16, 4 when not set; any other value fails with `invalid configuration: max_links must be 1 to 16, got <n>`. A node given no link host behaves exactly as before: it opens no link, and nothing in its P2P info, peer details or sync status mentions links.

# `defra.proximity.open`: The node opens links only to peers it would admit

- **Parents:** ["defra.proximity"]

When the host reports a discovered device and the node ID it advertises, the node asks the host to open a link to it, unless that node ID is one the node's explicit allowlist does not name, one it revoked, or one it hung up on with `DisconnectPeers`; those are never opened, and a refused discovery costs no link. A discovery while `max_links` links are open or opening is held, and is opened when one closes. A node never opens a second link to a node ID it already has one to. A device that advertised one node ID and proves another in the handshake is closed without being admitted, and the node does not ask to open a link to that device again until the host reports it lost and discovered again.

# `defra.proximity.open.both_dial`: Two nodes that open links to each other at once keep one

- **Parents:** ["defra.proximity.open"]

When two nodes each open a link to the other at the same time, the link the node with the lower node ID opened is kept and the other is closed, on both sides, so the two nodes end with one link between them.

# `defra.proximity.path`: A link is one more path to its peer

- **Parents:** ["defra.proximity"]

# `defra.proximity.path.replicator`: A replicator to a peer reachable only over a link replicates

- **Parents:** ["defra.proximity.path"]

Two nodes with no UDP path between them and one link: a replicator one adds to the other (`addP2PReplicator`) sends its existing documents and its later updates over the link, and the other node's queries return them.

# `defra.proximity.path.dial_by_id`: A peer known only through a link is dialed by its peer ID

- **Parents:** ["defra.proximity.path"]

While a link to a peer is open, `connectP2PPeers` with that peer's ID and no address connects over the link. `listP2PActivePeers` lists the peer, and its peer details name the link as its path (`"path": "link"`).

# `defra.proximity.path.private`: A link's address never leaves the node

- **Parents:** ["defra.proximity.path"]

The internal address the node gives a link appears in none of: `getP2PInfo`, the shareable address, the addresses peer exchange tells other peers, or the records the node publishes. A peer that learns of this node from a third node over UDP is never told a link address.

# `defra.proximity.path.interrupted`: A sync cut by a lost link finishes once the peer is back

- **Parents:** ["defra.proximity.path"]

A link that closes in the middle of a replicator push or a document fetch loses nothing and duplicates nothing: once a link to the same peer opens again (or the two nodes reach each other over UDP), the push and the fetch finish, and both nodes return the same query results as if the link had never dropped. The replicator retries in between as it does for any unreachable peer.
