# `defra.file.range`: Reading a byte range of a file field

- **Parents:** ["defra.file"]
- **Status:** "proposed"

A read names the document, the field and a byte range, and gets back exactly those bytes. The piece list turns the range into the pieces under it, so a player that seeks into a big file reads the pieces at its position rather than the whole value. The read runs outside a transaction and fetches pieces it does not hold as it goes.

# `defra.file.range.http`: A `Range` request answers 206 with those bytes

- **Parents:** ["defra.file.range"]
- **Scenarios:** []

`GET /api/v0/collections/Recording/document/<docID>/file/audio` with `Range: bytes=0-1023` over a `Recording` whose `audio` is 307200 bytes answers 206, `Content-Type: application/octet-stream`, `Content-Length: 1024` and `Content-Range: bytes 0-1023/307200`, with exactly the value's first 1024 bytes. A request for the whole value without a `Range` header answers 200, `Accept-Ranges: bytes`, `Content-Length: 307200` and `Content-Range: bytes 0-307199/307200`. A request for a suffix, `Range: bytes=-1024`, answers the value's last 1024 bytes with `Content-Range: bytes 306176-307199/307200`, and `Range: bytes=307200-` is refused (`defra.file.range.past_end`).

# `defra.file.range.pieces`: A range read reads only the pieces under it

- **Parents:** ["defra.file.range"]
- **Scenarios:** []

A range read walks the piece list to the range's offset and reads only the pieces that hold the range. A `Range: bytes=1048576-1049599` request over a 64 MiB value of pieces of 128 KiB reads the one piece that holds those bytes, and a node that holds only that piece answers it.

# `defra.file.range.memory`: A range read holds one piece in memory

- **Parents:** ["defra.file.range"]
- **Scenarios:** []

A range read loads one piece at a time, so its memory follows the piece and not the size of the value: a request for the whole 4 GiB value grows the node's memory by about one piece while it streams the answer.

# `defra.file.range.stitch`: A range across pieces comes back in order

- **Parents:** ["defra.file.range"]
- **Scenarios:** []

A range that crosses piece boundaries returns its pieces stitched in list order, with no piece repeated and no byte skipped: a `Range: bytes=131000-131200` request over a value whose pieces end at 131072 answers those 201 bytes, taken from the end of the first piece and the start of the second.

# `defra.file.range.repeat`: A repeated range read is served from the pieces already held

- **Parents:** ["defra.file.range"]
- **Scenarios:** []

A second request for a range whose pieces are already local returns its bytes without fetching a piece again: after a `Range: bytes=0-1023` request to a node holding the value's list but no piece, a second request for the same range answers the same bytes and asks no peer for a piece.

# `defra.file.range.reader`: The embedded API and the FFI read a file with seek

- **Parents:** ["defra.file.range"]
- **Scenarios:** []

The embedded Rust API and the C API give a reader with seek and read, so an app streams a file start to end without holding it whole. Seeking to an offset and reading 1024 bytes gives the same bytes an HTTP request for that offset gets.

# `defra.file.range.whole`: A player streams a file start to end

- **Parents:** ["defra.file.range"]
- **Scenarios:** []

A player that walks a value with range reads from its first byte to its last gets the value's bytes in order, and the node never holds the whole value to answer. A walk of a 4 GiB value in 1 MiB requests returns the bytes the upload sent, joined, and the node's memory stays about one piece.

# `defra.file.range.past_end`: A range past the end answers 416

- **Parents:** ["defra.file.range"]
- **Scenarios:** []

`Range: bytes=307200-` over a value of 307200 bytes, or any range that starts at or after its end, answers 416 with `Content-Range: bytes */307200` and the body `{"error": "range not satisfiable: requested 307200-, size 307200"}`. A range whose start is inside the value and whose end is past it is served to the end, as HTTP requires, and is not refused.

# `defra.file.range.bad`: An unparsable `Range` header answers 400

- **Parents:** ["defra.file.range"]
- **Scenarios:** []

`Range: bytes=abc-def`, `Range: items=0-10` and a header with no `bytes=` unit answer 400 with the body `{"error": "invalid range header: <header>"}` and no bytes. The node answers the whole value only when no `Range` header is sent: it never ignores a header it cannot read.

# `defra.file.range.unknown`: An unknown document or field answers 404

- **Parents:** ["defra.file.range"]
- **Scenarios:** []

A request for a docID no document has answers 404 with the body `{"error": "document not found or not authorized to access"}`, and so does a request for a document the caller may not read. A request naming a field the collection does not have answers 404 with the body `{"error": "field not found: Recording.bogus"}`, and a request naming a collection that does not exist answers 404 with the body `{"error": "collection not found: Bogus"}`.

# `defra.file.range.not_file`: A field that is not a `File` answers 400

- **Parents:** ["defra.file.range"]
- **Scenarios:** []

A request for a field of another kind answers 400 with the body `{"error": "field is not a File. Field: Recording.title"}`, and one for a `File` field that holds no value reads 404 with the body `{"error": "field has no value. Field: Recording.audio"}`.
