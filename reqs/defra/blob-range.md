# `defra.blob.range`: Reading a byte range of a Blob value

- **Parents:** ["defra.blob"]
- **Status:** "proposed"

A read names the document, the field and a byte range, and gets back exactly those bytes. A range read is `GET /api/v0/collections/<C>/document/<docID>/blob/<field>` with a `Range` header on the request, and the same bytes are what `bytes(offset:, length:)` answers in GraphQL (`defra.blob.read.slice`). For a cut value the piece list turns the range into the pieces under it, so a player that seeks into a big value reads the pieces at its position rather than the whole value; for an inline value the range is a slice of the bytes its field's block carries (`defra.blob.inline`). The read runs outside a transaction and fetches pieces it does not hold as it goes.

# `defra.blob.range.http`: A `Range` request answers 206 with those bytes

- **Parents:** ["defra.blob.range"]
- **Scenarios:** ["blob::range::a_range_the_whole_value_and_a_suffix_answer_their_bytes", "blob::range::an_empty_value_answers_200_to_a_range", "blob::range::a_range_names_the_version_it_reads"]

`GET /api/v0/collections/Recording/document/<docID>/blob/audio` with `Range: bytes=0-1023` over a `Recording` whose `audio` is 307200 bytes answers 206, `Content-Type: application/octet-stream`, `Content-Length: 1024` and `Content-Range: bytes 0-1023/307200`, with exactly the value's first 1024 bytes. A request for the whole value without a `Range` header answers 200 with `Accept-Ranges: bytes` and `Content-Length: 307200`, and no `Content-Range`, since that header is defined for a 206 and a 416 only. A request for a suffix, `Range: bytes=-1024`, answers the value's last 1024 bytes with `Content-Range: bytes 306176-307199/307200`, and `Range: bytes=307200-` is refused (`defra.blob.range.past_end`). The empty value of `defra.blob.empty` answers every `Range` request, `bytes=0-0` included, 200 with `Content-Length: 0` and an empty body, since it has no byte a range could name, and no 416. The request may also name the version it wants in a `version` query parameter holding a commit CID (`defra.piece.access.request`), and without it the version is the document's current one. A range read belongs to no transaction, so a request that names one answers 400 `{"error": "blob reads do not run in a transaction"}`.

# `defra.blob.range.mid_stream`: A failure after the response began ends the stream

- **Parents:** ["defra.blob.range"]
- **Scenarios:** ["a_body_that_loses_a_piece_ends_short"]
- **Scope:** "a crate test of the HTTP server, not testo: the piece must vanish between the first step of the answer and the next, which no client can time."

A read answers 503 before it sends any byte when no reachable holder can be found for the pieces it needs first (`defra.blob.partial.offline`), and a response already begun cannot become that 503. The first piece under the range is one of them, and for a read that decrypts an encrypted field the piece holding the nonce is the other (`defra.blob.range.pieces`); a `bytes=stored` read decrypts nothing and needs only the pieces under its range (`defra.blob.range.stored`). So a read sends its 206 once each of the pieces it needs first is local or being fetched from a holder that answered, and the rest of the range arrives as it is fetched (`defra.blob.partial`), the read starting at most four fetches at a time for itself (`defra.piece.fetch.cancel`). Should a piece the range needs after that turn out unreachable, the stream ends short of its `Content-Length` and the caller sees a broken response rather than a whole one: over a value whose first piece is local and whose second piece is held only by a peer that drops the connection, a `Range: bytes=0-8191` request over two 4096-byte pieces answers 206 with `Content-Length: 8192`, sends the first piece's 4096 bytes, and its body ends there; the client reads that as a failed transfer of 8192 bytes, never as the 8192 bytes they asked for, and the same request once the second piece is local answers 206 with every byte.

# `defra.blob.range.pieces`: A range read reads only the pieces under it

- **Parents:** ["defra.blob.range"]
- **Scenarios:** ["stores::piece_range::tests::a_range_inside_one_piece_reads_that_piece_only", "stores::piece_range::tests::a_missing_piece_is_refused_with_its_index_and_hash"]
- **Scope:** "crate tests, not testo: no testo client reaches a piece store yet and no route reads a Blob by range, so the range reader is driven at the store over a real in-memory engine. `a_range_inside_one_piece_reads_that_piece_only` records every key the read's transaction asks for and sees only the one piece holding the range, and `a_missing_piece_is_refused_with_its_index_and_hash` refuses a range over a piece the store does not hold, naming its index and hash."

A range read walks the piece list to the range's offset and reads only the pieces that hold the range, with one exception: the read-ahead of `defra.blob.partial.read_ahead`, which an open reader fetches ahead of the position it is returning and does not read for the answer (an HTTP request fetches ahead only inside its range). A `Range: bytes=1048576-1049599` request over a 64 MiB value cut at `@pieces(min: 128, avg: 128, max: 128)`, whose list is 512 pieces of 131072 bytes, reads the one piece that holds those bytes — the ninth, covering 1048576 to 1179647 — and a node that holds only that piece answers it. An inline value reads no piece at all. A range read of an encrypted field takes the whole blocks the range touches, so it reads every piece those blocks cover, which may reach past the range's own pieces (`defra.piece.access.encrypted`); a `bytes=stored` read decrypts nothing and reads the range's own pieces only (`defra.blob.range.stored`).

# `defra.blob.range.stored`: A stored-bytes request is measured in stored bytes

- **Parents:** ["defra.blob.range"]
- **Scenarios:** []

A request that asks a peer for a value's stored bytes, marked by `bytes=stored` (`defra.piece.access.request`, `defra.piece.fetch.verify`), is measured against the stored length throughout. `bytes=stored` with no `version` reads the document's current version, as a plain read does: its range bounds, its 416 check and its `Content-Range` total all use the number of stored bytes, which for an unencrypted field is the value's `size` and for an encrypted field its `size` plus 28 bytes for each of its blocks (`defra.piece.access.encrypted`). A plain read keeps the plain length and the 416 rule of `defra.blob.range.past_end` unchanged. Over a 131072-byte encrypted value, whose stored length is 131156: `bytes=stored` with `Range: bytes=131072-131155` answers 206 with those 84 stored bytes and `Content-Range: bytes 131072-131155/131156`, so a node missing the last piece fetches it and can check the value's last block; `bytes=stored` with `Range: bytes=0-131155` answers 206 with the whole stored value and `Content-Range: bytes 0-131155/131156`; and `bytes=stored` with `Range: bytes=131156-` answers 416 with `Content-Range: bytes */131156` and the body `{"error": "range not satisfiable: requested 131156-, size 131156"}`. The same three requests without `bytes=stored` are measured against 131072, so `Range: bytes=131072-131155` is the 416 of `defra.blob.range.past_end` and never a 206.

# `defra.blob.range.memory`: A range read holds one piece in memory

- **Parents:** ["defra.blob.range"]
- **Scenarios:** ["stores::piece_range::tests::a_four_mebibyte_value_read_in_64_kib_ranges_holds_one_piece_at_a_time"]
- **Scope:** "crate tests, not testo: a 4 GiB value and the node's memory are outside a crate test, so the same walk runs over 4 MiB of 64 KiB ranges and the reader's own accounting is measured: a range reaches into no more than the two pieces at its ends, and no chunk it hands over is longer than the longest piece, so one piece is held at a time."

A range read loads one piece at a time, so its memory follows the piece and not the size of the value: a request for the whole 4 GiB value grows the node's memory by about one piece while it streams the answer. A `GET /api/v0/collections/Recording/document/<docID>/blob/audio` with no `Range` header over a 4 GiB value answers 200 with `Content-Length: 4294967296`, and the node's memory grows by less than 16 MiB while it answers.

# `defra.blob.range.stitch`: A range across pieces comes back in order

- **Parents:** ["defra.blob.range"]
- **Scenarios:** ["stores::piece_range::tests::a_range_across_three_pieces_stitches_in_order", "stores::piece_range::tests::a_range_between_a_whole_piece_and_a_split_one_reads_both"]
- **Scope:** "crate tests, not testo: no testo client reaches a piece store yet, so the stitch is driven at the range reader. `a_range_across_three_pieces_stitches_in_order` takes a range from inside the second piece to inside the fourth and checks the three chunks it is handed, in list order and each piece once, join to the value's own bytes; `a_range_between_a_whole_piece_and_a_split_one_reads_both` reads across the join of a whole piece and one stored as parts, including over a part boundary."

A range that crosses piece boundaries returns its pieces stitched in list order, with no piece repeated and no byte skipped: a `Range: bytes=131000-131200` request over a value whose pieces end at 131072 answers those 201 bytes, taken from the end of the first piece and the start of the second.

# `defra.blob.range.repeat`: A repeated range read is served from the pieces already held

- **Parents:** ["defra.blob.range"]
- **Scenarios:** ["stores::piece_range::tests::a_repeated_range_read_returns_the_same_bytes_and_writes_nothing"]
- **Scope:** "crate tests, not testo: no testo client reaches a piece store yet, so the repeat is driven at the range reader over an in-memory engine. `a_repeated_range_read_returns_the_same_bytes_and_writes_nothing` checks a second read of the same range answers the same bytes, asks for the same keys and writes none: the reader keeps no cache of its own and the store serves the second read."

A second request for a range whose pieces are already local returns its bytes without fetching a piece again: after a `Range: bytes=0-1023` request to a node holding the value's list but no piece, a second request for the same range answers the same bytes and asks no peer for a piece.

# `defra.blob.range.reader`: The embedded API and the FFI read a Blob with seek

- **Parents:** ["defra.blob.range"]
- **Scenarios:** ["stores::piece_reader::tests::a_seek_then_read_answers_the_bytes_at_the_seek", "stores::piece_reader::tests::a_reader_surfaces_a_missing_piece", "blob_seek::a_seek_reads_from_there_and_a_seek_past_the_end_reads_nothing", "blob_seek::a_value_read_to_its_end_comes_whole_and_each_piece_once", "blob_reader::only_who_may_read_the_document_opens_a_reader", "blob_reader::tests::a_value_reads_to_its_end_and_from_a_seek"]
- **Scope:** "crate tests, not testo: the reader is a Rust API and a C API no testo client calls. `blob_reader::tests` covers the C API, `blob_reader` the embedded node, and `stores::piece_reader::tests` the reader of the storage crate."

The embedded Rust API and the C API give a reader with seek and read, so an app streams a value start to end without holding it whole. Seeking to offset 1048576 and reading 1024 bytes gives the same bytes `GET /api/v0/collections/Recording/document/<docID>/blob/audio` with `Range: bytes=1048576-1049599` answers 206 with, and the same bytes `bytes(offset: 1048576, length: 1024)` answers in GraphQL. The reader loads the pieces under the range it answers and no others: over a 4 GiB value, opening the reader, seeking to `4294967296 - 1048576` and reading 4096 bytes grows the node's memory by about one piece and not by the value, it reads the pieces that hold those bytes rather than the value's first piece, and a seek backwards to offset 0 afterwards answers the value's first bytes without the value ever being held whole (`defra.blob.range.pieces`). The reader's own `size` and its seek past the end answer as a range read does: `size` is the value's `size`, and a read at `size` or beyond returns no bytes, as a reader at its end does.

# `defra.blob.range.whole`: A player streams a value start to end

- **Parents:** ["defra.blob.range"]
- **Scenarios:** ["stores::piece_range::tests::a_whole_value_reads_start_to_end_in_order"]
- **Scope:** "crate tests, not testo: a 4 GiB value is outside a crate test, so the walk runs over a 1 MiB value and checks a whole-value read and a walk of 100000-byte ranges both join to the value byte for byte."

A player that walks a value with range reads from its first byte to its last gets the value's bytes in order, and the node never holds the whole value to answer. A walk of a 4 GiB value in 1 MiB requests returns the bytes the upload sent, joined, and the node's memory stays about one piece: 4096 requests of `Range: bytes=<start>-<start+1048575>` each answer 206 with `Content-Range: bytes <start>-<start+1048575>/4294967296`, their bodies joined are the value byte for byte, and the node's memory stays under 16 MiB for the whole walk. Every request of a walk names the same version in its `version` query parameter (`defra.piece.access.request`), so a write that changes the field between two of them changes no byte of the walk: with the field updated from `<A>` to `<B>` between the first request and the second, the walk's remaining requests name the commit that named `<A>` and their bodies join with the first to give `<A>` byte for byte. A walk whose requests name no version is not bound this way and may read a newer value part way, so a client that walks a value across writes names the version it began on.

# `defra.blob.range.past_end`: A range past the end answers 416

- **Parents:** ["defra.blob.range"]
- **Scenarios:** ["stores::piece_range::tests::a_range_ending_at_the_value_end_is_served_and_past_it_refused", "blob::range::a_range_past_the_end_is_refused_and_one_over_it_is_cut"]
- **Scope:** "testo scenarios over HTTP, and a crate test for the range reader's own rule: a range ending at the value's end is served, one starting at or past it is refused naming the offset and the size, and one starting inside and ending past it is served to the end."

`Range: bytes=307200-` over a value of 307200 bytes, or any range that starts at or after its end, answers 416 with `Content-Range: bytes */307200` and the body `{"error": "range not satisfiable: requested 307200-, size 307200"}`, except over the empty value, which answers 200 as `defra.blob.range.http` says. A range whose start is inside the value and whose end is past it is served to the end, as HTTP requires, and is not refused.

# `defra.blob.range.bad`: An unparsable `Range` header answers 400

- **Parents:** ["defra.blob.range"]
- **Scenarios:** ["blob::range::a_range_no_one_can_read_is_refused_and_another_unit_is_ignored"]

`Range: bytes=abc-def` and a `bytes` range with no valid first or last position answer 400 with the body `{"error": "invalid range header: <header>"}` and no bytes. A `Range` header in a unit the node does not serve is ignored, as HTTP requires, so `Range: items=0-10` answers the whole value 200 exactly as a request with no `Range` header does, and a header with no unit at all is refused 400 as above. The node answers the whole value only when it is sent no `Range` header, or one in another unit, and never ignores a `bytes` range it cannot read.

# `defra.blob.range.unknown`: An unknown document or field answers 404

- **Parents:** ["defra.blob.range"]
- **Scenarios:** ["blob::range::an_unknown_document_field_or_collection_answers_404", "blob::range::a_document_the_caller_may_not_read_answers_404"]

A request for a docID no document has answers 404 with the body `{"error": "document not found or not authorized: <docID>"}`, and so does a request for a document the caller may not read. A request naming a field the collection does not have answers 404 with the body `{"error": "field not found: Recording.bogus"}`, and a request naming a collection that does not exist answers 404 with the body `{"error": "Collection 'Bogus' not found"}`.

# `defra.blob.range.not_blob`: A field that is not a `Blob` answers 400

- **Parents:** ["defra.blob.range"]
- **Scenarios:** ["blob::range::a_string_field_answers_400_and_a_field_with_no_value_404"]

A `GET /api/v0/collections/Recording/document/<docID>/blob/title` over a `title: String` field answers 400 with the body `{"error": "field is not a Blob. Field: Recording.title"}`, and the same request over a `Blob` field that holds no value answers 404 with the body `{"error": "field has no value. Field: Recording.audio"}`.
