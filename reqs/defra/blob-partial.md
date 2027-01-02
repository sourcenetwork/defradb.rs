# `defra.blob.partial`: Keeping part of a value and fetching the rest on read

- **Parents:** ["defra.blob"]
- **Status:** "proposed"

A device that cannot hold a whole library keeps a value's `{hash, size}` and its piece list, and its pieces arrive as they are read. Any peer serves any piece it has verified, so a value plays while its remainder is still being fetched. A read is `GET /api/v0/collections/<C>/document/<docID>/blob/<field>` with a `Range` header on the request, or `bytes(offset:, length:)` in GraphQL (`defra.blob.read.slice`).

# `defra.blob.partial.visible`: A version is visible once its hash and list are local

- **Parents:** ["defra.blob.partial"]
- **Scenarios:** ["blob::peers::a_synced_value_shows_its_hash_before_its_pieces"]

A value whose hash and piece list are local reads back in GraphQL before any of its pieces are local: `query { Recording { audio { hash size local } } }` answers `{"hash": "<hash>", "size": 307200, "local": false}`, and the query asks no peer for a piece.

# `defra.blob.partial.read`: A read fetches the pieces it is missing

- **Parents:** ["defra.blob.partial"]
- **Scenarios:** ["blob::peers::a_read_fetches_the_pieces_it_lacks", "blob::peers::a_range_read_fetches_only_its_pieces", "blob::peers::a_view_that_renames_a_value_brings_its_pieces", "blob::peers::a_view_through_a_lens_brings_the_pieces_of_the_document_it_read", "blob::range::a_range_brings_the_pieces_it_lacks_from_a_peer"]

A range read of a value whose pieces are not local fetches the missing pieces and returns the range's bytes. A `Range: bytes=0-1023` request over a value whose list is local and whose pieces are not answers 206 with the value's first 1024 bytes, and the pieces it needed are local afterwards. A read through a view fetches as the source document, whatever name the view or its lens gives the field: a row a lens makes reads the pieces of the document the lens read last. A caller in the same process that stops waiting frees its fetches at once. A GraphQL request over HTTP runs to its end even when its client has left, so its fetches end with it.

# `defra.blob.partial.outside_txn`: A partial read runs outside a transaction

- **Parents:** ["defra.blob.partial"]
- **Scenarios:** []

A read that fetches missing pieces holds no transaction while it waits on a peer: it finds the commit that names the value in a short read-only transaction, which ends before the first peer is asked, and it pins the version's view for the length of the read and validates nothing at commit, so no write waits on it. While a `Range: bytes=0-1023` request waits a second for a slow peer, `mutation { update_Recording(docID: "bae-<id>", input: {title: "talk", audio: {hash: "<B>", size: 409600}}) { _docID } }` answers 200 with the document's ID, and the range read still answers 206 with the 1024 bytes of the version it began on, the one that named `<A>`, so the reader sees the version it began on and never a mix of two; the query after it answers `{"audio": {"hash": "<B>", "size": 409600}}`. No write is refused while the read waits, and a read that pins a version and then finds its pieces unreachable fails as `defra.blob.partial.offline` says without leaving a transaction behind.

# `defra.blob.partial.read_ahead`: An open reader fetches four pieces ahead by default

- **Parents:** ["defra.blob.partial"]
- **Scenarios:** ["blob_seek::a_read_leaves_the_pieces_ahead_of_it_local", "blob_seek::a_reader_of_a_range_fetches_nothing_past_it", "blob_reader::a_reader_streams_a_value_another_node_holds"]
- **Scope:** "crate tests, not testo: the reader is a Rust API no testo client calls."

An open reader — the embedded or FFI reader of `defra.blob.range.reader` — fetches four pieces ahead of the one it is returning, unless the node sets another count. An operator sets that count in pieces with `--blob-read-ahead`, `DEFRA_BLOB_READ_AHEAD` or `blob.read_ahead` in the configuration file, with the usual override order, and a value of 0 turns read-ahead off. Read-ahead starts once the read it follows has its bytes, and asks for its pieces in groups of four that run side by side, so a larger count keeps more fetches under way, always within the node's own ceiling (`defra.piece.fetch.slow`). An embedding program sets the count for the node with `with_blob_read_ahead`, or for one reader with `with_read_ahead`. An HTTP request for a value or a range of it looks ahead the same way while its body is sent, but never past the range it asked for, and what it still has on its way ends with the request (`defra.piece.fetch.cancel`). A GraphQL `bytes(offset:, length:)` call answers all its bytes at once and does no read-ahead. A player that reads the value's first piece through an open reader has the next four pieces fetched, and a node started with a read-ahead of one fetches only the next piece. Over a 131072-byte value cut at `@pieces(min: 4, avg: 4, max: 4)`, which is 32 pieces of 4096 bytes, a read at offset 0 of 4096 bytes on one open reader leaves 5 pieces local once the read-ahead fetches have completed with the default read-ahead, and 2 with a read-ahead of one, and `query { Recording { audio { hash size local } } }` answers `local: false` in both cases. Over HTTP a `Range: bytes=0-4095` request has no piece ahead of it to fetch and leaves exactly 1 piece local after the 206 completes.

# `defra.blob.partial.seek`: Read-ahead re-aims after a seek

- **Parents:** ["defra.blob.partial"]
- **Scenarios:** ["blob_seek::a_seek_away_ends_the_fetches_ahead_and_a_near_one_keeps_them", "blob_seek::a_dropped_reader_ends_its_fetches"]
- **Scope:** "crate tests, not testo: the reader is a Rust API no testo client calls."

A read that seeks reads ahead from the new position and drops the read-ahead it no longer needs: a player that seeks to the last piece fetches the pieces from that position and stops fetching the ones it left behind. Over the 32-piece value of `defra.blob.partial.read_ahead`, on one open read — the embedded or FFI reader of `defra.blob.range.reader`, reading 4096 bytes at offset 0 and then seeking to 126976 and reading 4096 bytes — the first read starts its read-ahead into the pieces after it, the seek drops those read-ahead fetches, the read at offset 126976 answers with the last piece's 4096 bytes, and no piece between the two positions arrives after that read.

# `defra.blob.partial.policy`: A partial copy is the node's policy

- **Parents:** ["defra.blob.partial"]
- **Scenarios:** []

A node keeps all pieces of a value, or its list plus the pieces it has read, as its own policy, so a node told to keep whole values answers for any value it holds and one told to keep what it reads answers as its pieces arrive. A node that keeps whole values reports `local: true` for a value it holds, and one that keeps what it reads reports `local: false` until every piece has been read: `query { Recording { audio { hash size local } } }` answers `{"hash": "<hash>", "size": 307200, "local": true}` on the first and `"local": false` on the second before its pieces are read.

# `defra.blob.partial.offline`: A miss with no reachable holder is a typed offline error

- **Parents:** ["defra.blob.partial"]
- **Scenarios:** ["blob::peers::a_value_nobody_reachable_holds_is_an_offline_error", "blob::range::a_range_nobody_reachable_holds_answers_503", "blob_fetch::a_node_without_peers_names_the_version"]

A read with any of the pieces it needs first (`defra.blob.range.mid_stream`) not local, with no peer that holds it reachable, fails before any byte of the answer is sent, with an error containing `not available offline. Field: Recording.audio, Version: <commit CID>`, rather than hanging. The HTTP answer is 503 with `{"error": "not available offline. Field: Recording.audio, Version: <commit CID>"}`, and `local` stays `false`. A GraphQL `bytes(offset:, length:)` read with any piece it needs unreachable fails with this same error and returns no partial value. Once the response has begun, a later piece that turns out to be unavailable cannot be answered this way, and the stream ends as `defra.blob.range.mid_stream` says.

# `defra.blob.partial.local`: GraphQL reports whether the value is complete here

- **Parents:** ["defra.blob.partial"]
- **Scenarios:** ["blob::peers::an_uploaded_value_and_a_short_one_are_local", "blob::peers::a_synced_short_value_is_local", "blob::peers::a_materialized_view_answers_the_local_it_was_refreshed_with", "blob::peers::a_view_answers_the_local_its_source_selects"]

A Blob field selected as `audio { hash size local }` reports `local: true` when every piece the value names is this document's on the node (`defra.piece.access.possession`) and `local: false` when some are not: after an upload to the node itself the query answers `{"hash": "<hash>", "size": 307200, "local": true}`, and on a node that synced only the document and its list it answers the same hash and size with `"local": false`. Bytes the node holds for another document do not make this document's value local, so a document whose value arrived without its pieces reports `local: false` even where the same bytes sit for another document, and a read of it fetches them (`defra.blob.partial.read`). A value short enough to be stored inline is always local where its block is: its bytes travel inside its field's block (`defra.blob.inline`), so a node that synced the document holds them and reports `local: true`, and there is nothing to fetch for it. A materialized view answers the `local` its last refresh stored. A view whose source query selects members of the Blob and not `local` answers null for it, as it does for a `hash` or `size` its source does not select, unless its row holds the value's `size` and all its bytes: then the whole value is here and it answers true. A slice of the bytes, an empty one included, proves nothing about the rest; one whose source names no Blob, because a lens adds it, keeps the hash, the size and `local`.
