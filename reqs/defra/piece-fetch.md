# `defra.piece.fetch`: Fetching a Blob value's pieces from several peers at once

- **Parents:** ["defra.piece"]
- **Status:** "proposed"

One piece in flight at a time pays a full round trip per piece, so throughput follows latency rather than the link. The node keeps several piece fetches in flight across the peers that hold parts of the value, and a read that moves on drops the fetches it no longer needs. A read is `GET /api/v0/collections/<C>/document/<docID>/blob/<field>` with a `Range` header on the request.

# `defra.piece.fetch.in_flight`: Several piece fetches run at once across peers

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** []

A read of a value spread over several peers keeps more than one piece fetch in flight at a time, and its throughput grows with the number of pieces in flight. A node reading a value of 32 pieces from four peers that each answer in 50 ms fetches with four requests in flight and finishes in about eight round trips (400 ms), not thirty-two (1600 ms), and its throughput is above one piece per round trip: `GET /api/v0/collections/Recording/document/<docID>/blob/audio` with `Range: bytes=0-131071` over a 131072-byte value cut at `@pieces(min: 4, avg: 4, max: 4)` answers 206 with every byte of the value in about 400 ms.

# `defra.piece.fetch.holders`: The node records which peer holds which piece

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** ["piece_fetch::tests::the_peer_that_delivered_a_piece_of_the_value_is_asked_first"]

A fetched piece is recorded against the peer it came from, and a later fetch for that piece asks a peer that is known to hold it. After one fetch through peer `B`, a `Range: bytes=0-1023` request for a piece the node no longer holds is sent to `B` first, and a peer known not to hold a piece is not asked for it: with peers `A` and `B` both connected, only `B` receives the request.

# `defra.piece.fetch.cancel`: A seek drops the fetches it no longer needs

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** ["piece_fetch::tests::a_read_sends_no_more_than_its_share", "piece_fetch::tests::the_node_limit_holds_over_all_reads_and_the_oldest_goes_first", "piece_fetch::tests::a_cancelled_read_drops_only_what_nobody_else_needs", "pieces::client::tests::a_caller_that_gave_up_stops_its_fetch_though_nothing_else_happens"]

A read that seeks to another position drops the piece fetches for the position it left, and those fetches stop holding their slots; each read starts at most four fetches at a time for itself, covering the fetches it starts for its range and its read-ahead as well, and beside it the node keeps a ceiling of 64 piece fetches in flight at once. The node's 64 slots serve range fetches before read-ahead fetches, first come first served within each class, so a read-ahead fetch never takes a slot a range fetch is waiting for; a slot a read-ahead fetch already holds is not taken back, so with all 64 slots held by read-ahead fetches a range fetch waits until one of them ends. A read that finds no node slot waits for one, holds no node slot and asks no peer for the piece while it waits, and a read that waits past its fetch deadline fails as any fetch past its deadline does: the fetch is asked of another holder (`defra.piece.fetch.retry`), and with no holder that answers the read fails with `not available offline. Field: Recording.audio, Version: <commit CID>` before any byte is sent (`defra.blob.partial.offline`, as `defra.piece.fetch.verify` says), or ends the stream as `defra.blob.range.mid_stream` says once a byte has been sent. Once a read holds a slot it fetches the piece as any read does. An open reader — the embedded or FFI reader of `defra.blob.range.reader` — reads ahead up to the end of the value, and an HTTP request only inside the range it asked for; a GraphQL `bytes(offset:, length:)` call does no read-ahead (`defra.blob.partial.read_ahead`). Each read holds only the slots of its own fetches, so a second read of the same value keeps the fetches it started, and a piece both reads need is fetched once and delivered to both: the fetch belongs to the read that started it and holds that read's slot, the second read waits on it without taking a slot of its own, and if the first read ends while the second still needs the fetch, the fetch goes on and its slot passes to the second read and counts toward that read's four: a read starts no new fetch while it holds four or more, so a hand-off can leave it holding five for a moment, and it never starts a fifth. Over HTTP every request is a read of its own: the request carries no session or reader name, so two range requests for the same document and version are two reads and not one reader seeking, and a request's fetches end with that request, never with another request's start: a client that sends `Range: bytes=0-131071` and keeps that request open while it sends a second one for another range leaves the first request's fetches running for the first, and only the first request closing drops the fetches it alone needed — unfilled ones are dropped, any piece it verified stays stored, and a fetch another open request still needs goes on for that request. Seeking is therefore the embedded and FFI caller holding one read open (`defra.blob.range.reader`), or a client reconnecting with a range that asks for a different position. A player that reads at offset 0 and seeks to the last piece asks for the pieces at the new position, and the fetches for offset 0 stop arriving and leave the in-flight count: over the 32-piece value of `defra.blob.partial.read_ahead`, whose last piece is the 4096 bytes from offset 126976, with four fetches in flight for offset 0 and a read at offset 126976, the four offset-0 fetches end unfilled and the count drops to the one fetch the new position needs, and the read starts no more than four. A read that reaches the value's last piece has no later piece to read ahead, so there the count is the pieces still to fetch and may sit below four: a read at offset 126976 of 4096 bytes over that value fetches one piece.

# `defra.piece.fetch.verify`: A piece is verified before it is stored

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** ["pieces::client::tests::bad_bytes_are_not_stored_and_that_peer_is_not_asked_again", "pieces::client::tests::corrupt_piece_bytes_are_not_stored_and_another_peer_is_asked"]

A node fetching a piece asks the peer for that piece's stored bytes, naming the document, field, version and the bytes the piece covers, under the same check a value read passes (`defra.piece.access.check`), and verifies the answer against the piece name before storing any of them; the caller's own slice is cut out of the verified piece. The request says it asks for stored bytes rather than plain bytes: `GET /api/v0/collections/Recording/document/bae-<id>/blob/audio?version=<commit CID>&bytes=stored` with `Range` over the stored offsets, where a value read carries `version` alone (`defra.piece.access.request`), so a peer always knows which answer to send and never has to guess from the range. For an unencrypted value those stored bytes are the value's bytes, and the answer to a `bytes=stored` request over an unencrypted field is the same 206 the value read gives. For an encrypted field they are the ciphertext the piece is named over, so a fetching node verifies them without any key and the value is decrypted only where it is read (`defra.piece.access.encrypted`); the piece-level fetch returns those stored bytes and the value-level read still returns plain bytes. A piece whose bytes do not hash to the name it was asked for is refused with `piece bytes do not hash to the piece name. Name: <name>`, and none of its bytes are stored: treating a `Range: bytes=0-1023` request answered by peer `A` with corrupted bytes, the node records that refusal, stores nothing under that name, and fetches the piece from peer `B` instead, which answers 206 with the value's first 1024 bytes. When no other holder has the piece, the read fails as an unreachable piece does (`defra.blob.partial.offline`, or `defra.blob.range.mid_stream` once a byte has been sent), and the store still holds nothing under the corrupted name.

# `defra.piece.fetch.liar`: A peer that sends bad bytes is dropped

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** ["piece_fetch::tests::a_peer_that_sent_bad_bytes_is_asked_for_nothing_again"]

After a peer sends a piece that fails its hash, the node stops asking that peer for pieces, and the pieces it sent that did verify stay. The read goes on with the other holders and answers its 206: peer `A` sends one piece that fails its hash, the value completes from peer `B`, the `Range: bytes=0-1023` request answers 206 with those bytes, and a later read of the same value sends `A` no piece request.

# `defra.piece.fetch.resume`: A resumed fetch asks only for what is missing

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** ["blob::range::a_restarted_node_keeps_what_it_fetched_and_brings_the_rest", "pieces::client::tests::a_resumed_fetch_asks_only_for_what_is_missing"]

A fetch that stopped part way, and is asked again, requests only the pieces it does not already hold, so verified pieces are not fetched twice: a read of a 32-piece value that stopped after 10 pieces asks a peer for the 22 it lacks, and the `Range: bytes=0-131071` request that follows answers 206 with the whole value.

# `defra.piece.fetch.partial`: A peer holding part of a value fetches only the rest

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** ["blob::range::a_value_held_for_another_document_is_still_fetched_for_this_one", "pieces::client::tests::a_resumed_fetch_asks_only_for_what_is_missing"]

A node that holds some of a value's pieces fetches the missing ones and reads the value complete. A node holding the value's list and half of the value's pieces, as this document's (`defra.piece.access.possession`), reads the whole value once the other half arrives, and it never asks a peer for a piece it already holds for this document: `GET /api/v0/collections/Recording/document/<docID>/blob/audio` with `Range: bytes=0-131071` answers 206 with every byte, and the peer receives requests for the 16 pieces it holds and none for the 16 already local. Bytes the node holds for another document are not counted as held for this one, so a read of a document whose pieces never arrived for it fetches them even when the same bytes sit on the node for another document.

# `defra.piece.fetch.retry`: A retry goes to another holder

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** ["piece_fetch::tests::a_failed_piece_goes_to_another_peer_and_ends_when_none_is_left", "pieces::client::tests::the_next_peer_is_asked_when_one_refuses", "piece_fetch::tests::a_peer_whose_link_was_lost_is_asked_once_more", "piece_fetch::tests::a_lost_peer_is_asked_after_every_other", "pieces::client::tests::the_only_peer_is_asked_again_when_its_link_was_lost", "pieces::client::tests::a_lost_link_repeats_only_the_request_it_cut", "blob::range::a_peer_killed_and_back_at_once_still_serves_the_rest", "blob::range::a_killed_peer_that_dials_back_serves_the_rest", "blob::range::a_read_under_way_goes_on_when_its_killed_peer_dials_back", "pieces::client::link::tests::a_reply_that_takes_longer_than_the_patience_still_arrives", "pieces::handler::tests::a_slow_reader_that_keeps_reading_gets_the_whole_reply", "pieces::handler::tests::a_reader_that_stops_reading_loses_its_stream"]

A piece fetch that fails at one peer is retried at another peer that holds the piece, not at the one that failed: a piece peer `A` does not answer for is asked of peer `B`, and the read returns its bytes. A `Range: bytes=0-1023` request over a value held by `A` and `B` answers 206 with those bytes when `A` drops the connection and `B` does not. A peer whose link ends before it answers may only have restarted, so it is asked for that piece once more, after every other peer that may be asked: when `A` alone holds the value, is killed and is back on its address at once, `Range: bytes=8192-16383` answers 206 with its bytes. A node that sees such a peer connect again gives the old link up at once: a request `A` had not answered when it was killed goes to it again over the new link, so the read ends within seconds and does not wait for the old link to time out. A second lost link counts as a failure, so the read ends with `not available offline` when `A` does not come back (`defra.blob.partial.offline`).

A slow reply is not a failed one. Both sides wait up to 30 s for each 64 KiB of a reply and up to 20 minutes for all of it, so a large piece list still arrives over a slow link, and a side that stops moving for 30 s is given up.

# `defra.piece.fetch.slow`: One slow peer does not hold the others back

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** ["pieces::client::tests::a_silent_peer_does_not_hold_back_what_another_peer_has"]

While one peer answers slowly, the pieces the other peers hold keep arriving, so a read of what they hold is not held to the slowest peer's rate: over a 32-piece value whose pieces the fast peers hold for the first 24 and the slow peer for the last 8, with the slow peer answering a piece in 5 s and the others in 50 ms, `Range: bytes=0-98303` answers 206 in about 300 ms with those 24 pieces — six round trips of 50 ms at four fetches in flight. The ceiling of four caps the fetches a read starts and covers its read-ahead; every range fetch is issued before any read-ahead fetch starts, and the node's 64 slots serve range fetches before read-ahead ones (`defra.piece.fetch.cancel`), so a read-ahead fetch never takes the slot a 206 is waiting for. Over HTTP `Range: bytes=0-98303` fetches only its 24 pieces, about 300 ms, and starts no slow-peer fetch, since an HTTP request reads nothing ahead past its range and its fetches end with it: a second request, `Range: bytes=0-131071`, is a new read that fetches the 8 slow pieces itself, four at a time at 5 s each, and answers 206 in about 10 s. On one open reader — an embedded or FFI stream (`defra.blob.range.reader`), reading 98304 bytes at offset 0 and then 32768 bytes at offset 98304 — the first read answers in the same about 300 ms, and once its 24 range fetches are issued, at about 300 ms, it starts four slow-peer fetches as read-ahead, for pieces 24 to 27, each answered in 5 s from the slow peer. The second read, issued once the first has answered, needs those four pieces, which are already that open read's fetches and hold its four slots (`defra.piece.fetch.cancel`): nothing is handed over, the second read waits on them and starts no fetch of its own while it holds four. They land at about 5.3 s, it then fetches pieces 28 to 31 in four fetches of 5 s, and it returns its 32768 bytes at about 10.3 s, when all 32 pieces are local.

# `defra.piece.fetch.unpaced`: Piece transfer is not paced per document

- **Parents:** ["defra.piece.fetch"]
- **Scenarios:** []

Piece transfer does not go through the per-document replication pacing that limits a document's pushes, so a value's pieces are not queued behind it. A node that is pushing a large document slowly still serves a value's pieces at its link's rate, and a peer that holds the pace-limited document is not made slow at fetching pieces: with a document push sized to take a minute, a `Range: bytes=0-16777215` request over a 16 MiB value from the same peer answers 206 well before that minute is up.
