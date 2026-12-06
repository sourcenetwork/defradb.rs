# `defra.file.partial`: Keeping part of a value and fetching the rest on read

- **Parents:** ["defra.file"]
- **Status:** "proposed"

A device that cannot hold a whole library keeps a value's root and piece list, and its pieces arrive as they are read. Any peer serves any piece it has verified, so a value plays while its remainder is still being fetched.

# `defra.file.partial.visible`: A version is visible once its root and list are local

- **Parents:** ["defra.file.partial"]
- **Scenarios:** []

A value whose root and piece list are local reads back in GraphQL before any of its pieces are local: `Recording { audio { root size local } }` answers the value's root and size with `local: false`, and the query asks no peer for a piece.

# `defra.file.partial.read`: A read fetches the pieces it is missing

- **Parents:** ["defra.file.partial"]
- **Scenarios:** []

A range read of a value whose pieces are not local fetches the missing pieces and returns the range's bytes. A `Range: bytes=0-1023` request over a value whose list is local and whose pieces are not answers 206 with the value's first 1024 bytes, and the pieces it needed are local afterwards.

# `defra.file.partial.outside_txn`: A partial read runs outside a transaction

- **Parents:** ["defra.file.partial"]
- **Scenarios:** []

A read that fetches missing pieces runs outside a transaction, so it does not hold a transaction open while it waits on a peer: a range read that waits a second for a slow peer leaves no open transaction behind, and a write to the same document made meanwhile is not held back by it.

# `defra.file.partial.read_ahead`: A read fetches four pieces ahead by default

- **Parents:** ["defra.file.partial"]
- **Scenarios:** []

A read fetches four pieces ahead of the one it is returning, unless the node sets another count: a player that reads the value's first piece has the next four pieces fetched, and a node started with a read-ahead of one fetches only the next piece.

# `defra.file.partial.seek`: Read-ahead re-aims after a seek

- **Parents:** ["defra.file.partial"]
- **Scenarios:** []

A read that seeks reads ahead from the new position and drops the read-ahead it no longer needs: a player that seeks to the last piece fetches the pieces from that position and stops fetching the ones it left behind.

# `defra.file.partial.policy`: A partial copy is the node's policy

- **Parents:** ["defra.file.partial"]
- **Scenarios:** []

A node keeps all pieces of a value, or its list plus the pieces it has read, as its own policy, and a pin keeps a value complete and readable offline. A node that keeps whole values reports `local: true` for a value it holds, and one that keeps what it reads reports `local: false` until every piece has been read.

# `defra.file.partial.pinned`: A pinned value is complete and reads offline

- **Parents:** ["defra.file.partial"]
- **Scenarios:** []

A pinned value has every piece it names on the node, and reads whole with no peer reachable: `Recording { audio { root size local } }` answers `local: true`, and a range read of the whole value over a node with no peer connection returns its bytes.

# `defra.file.partial.offline`: A miss with no reachable holder is a typed offline error

- **Parents:** ["defra.file.partial"]
- **Scenarios:** []

A read of a range whose pieces are not local, with no peer that holds them reachable, fails with an error containing `not available offline. Field: Recording.audio, Version: <commit CID>`, rather than hanging or returning a short read. The HTTP answer is 503 with `{"error": "not available offline. Field: Recording.audio, Version: <commit CID>"}`, and `local` stays `false`.

# `defra.file.partial.local`: GraphQL reports whether the value is complete here

- **Parents:** ["defra.file.partial"]
- **Scenarios:** []

A file field selected as `audio { root size local }` reports `local: true` when every piece the value names is on the node and `local: false` when some are not: after an upload to the node itself the query answers `{"root": "<root>", "size": 307200, "local": true}`, and on a node that synced only the document and its list it answers the same root and size with `"local": false`.
