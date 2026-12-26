# `defra.proximity`: Nodes near each other connect over local links

- **Parents:** ["defra"]

An application embedding a node can hand it local links: byte channels to nearby devices that the application's platform layer opens, such as Bluetooth LE L2CAP channels on a phone. The application reports what its radio discovers and moves bytes; the node decides which discovered peers to open links to, and runs pinc over each link as one more path to that peer. Everything above pinc (the handshake, admission, replicators, document sync, signed pushes, ACP) works over a link as it does over UDP. Two nodes with no network between them replicate through explicit replicators. It is an embedder API (the in-process node and the C API) with no HTTP, CLI or Go surface, so its scenarios run under the in-process client, over an in-memory link host that stands in for the radio.

# `defra.proximity.identity`: A local link proves the endpoint's complete peer identity

- **Parents:** ["defra.proximity"]
- **Scope:** "The refusal paths for a wrong key, either signature half, a changed algorithm, and a truncated or oversized proof are checked by the `defra-pinc` crate test `local_link::proof::tests::hybrid_link_proofs_bind_the_key_and_both_signature_halves`; Testo drives the link host through valid messages and cannot inject malformed proofs."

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

# `defra.proximity.host`: The radio's side of a link is a short contract

- **Parents:** ["defra.proximity"]

The application's radio (the link host) is told to open, send on, close and resume links, and reports what it discovers, loses, opens, accepts, receives and closes. Every call in either direction returns at once.

# `defra.proximity.host.handles`: The radio names its links, and the node uses only names it was given

- **Parents:** ["defra.proximity.host"]

The radio names each link with a handle of its own when it reports it: `opened` for a link the node asked for (naming the node's request), `accepted` for one a nearby device opened (naming the device). The radio reports a link once its channel can take bytes, and the node names the link by that handle in every later call; the node never asks the radio to send on, close or resume a handle it was not given, so a radio keeps no bytes to send on a link it has not reported. Bytes the radio receives on a link before its report naming the link returns are a different matter: the far end may send as soon as its own node takes the link, so the radio holds them and reports them, in order, once that report has returned. The node may send on a link before the report naming it returns. A report naming a handle that already names an open link is refused (it answers 0), the radio closes that channel and reports nothing more about it, and the open link goes on. A refused report from `opened` releases the node's request, so the node may ask again. A second report of the same request and handle, while the first stands, is refused and releases nothing: the first report keeps the request. A link the radio reports closed once its report returned, but before the node has looked at it, is never counted as open, and a request it answered is released, so the node asks for that device again while it is in range. A handle names one link for the life of the node: a radio does not reuse one.

# `defra.proximity.host.reports`: Discoveries, losses and failed opens are never refused

- **Parents:** ["defra.proximity.host"]

`discovered`, `lost` and `open_failed` answer nothing: the node keeps the latest of each device's reports, so a loss or a failed open is never dropped, and a device reported discovered and then lost before the node looks is lost. The radio reports each device one call at a time, in the order it learned them (different devices may be reported at once from different threads), and the node never takes a sighting the radio made before a loss of that device it has already applied. A discovery whose advertised peer ID is not a peer ID is ignored. `send` answers whether the radio queued the bytes; bytes it did not queue are dropped, as a full UDP buffer drops a datagram, and a handshake message the radio did not queue closes the link.
