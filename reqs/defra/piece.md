# `defra.piece`: Content-defined pieces and the piece list

- **Parents:** ["defra"]
- **Status:** "proposed"

A value's bytes are cut where the content says, each piece is named by the hash of its own bytes, and a flat piece list names the pieces in order with their lengths and records the cut it was made with (`defra.piece.list.spec`). The list's own hash is the piece-list root, which the version's field block carries beside the value's `{hash, size}`, so the version that names a value names the list it was cut into (`defra.piece.list.bound`). Pieces and lists sit below the CRDT layer: they have no DAG, take no merge and are never edited, and a new version of a value adds pieces and reuses the ones that did not change.

# `defra.piece.cut`: Pieces are cut at content-defined boundaries

- **Parents:** ["defra.piece"]

Bytes are cut with FastCDC at a boundary that follows a rolling hash of nearby bytes rather than an offset, using the field's own sizes (`defra.blob.pieces`): a minimum of 64 KiB, a target of 128 KiB and a maximum of 512 KiB unless the field declares others with `@pieces`. So no piece is shorter than the minimum or longer than the maximum, except the last piece of a value, which is what remains. The sizes a cut ran at, the cutter, its version, its normalization level and its gear table are recorded in the list the cut produces (`defra.piece.list.spec`), so the bytes say how they were cut. An upload of 1048576 bytes to a field with `@pieces(min: 64, avg: 128, max: 512)` commits a list whose entries are all between 65536 and 524288 bytes except the last, and whose lengths add up to 1048576.

# `defra.piece.cut.restart`: A cut restarts at any piece boundary and gives the same pieces

- **Parents:** ["defra.piece.cut"]
- **Scenarios:** []

Every piece boundary is a place a cut may start again: cutting on from the end of a piece gives that following piece and the rest exactly as one pass over the whole value does, since a boundary follows the bytes around it and not the offset it sits at. So the bytes after any piece are a value that cuts on its own, and a piece list assembled from the pieces before a boundary and a cut of the bytes after it is the list one pass over the whole value gives. Cutting the bytes that follow any piece boundary of a 16 MiB value on their own gives the same pieces and lengths as one pass over the whole value gives for them, and a value whose first 8388608 bytes were cut and stored before its remainder arrived commits the piece list one pass over all of it commits.

# `defra.piece.hash`: A piece is named by the hash of its bytes

- **Parents:** ["defra.piece"]
- **Scenarios:** []

Each piece is a content-addressed value named by its BLAKE3 hash, written as a CIDv1 string with the raw codec and the BLAKE3 multihash, and that string is both its storage key and its transfer name. The piece codec and hash function are what the list records (`defra.piece.list.spec`): the raw codec `0x55` and `blake3`. A peer verifies a piece as it arrives by hashing it and comparing. The bytes `hello` are named `bafkr4i...`, the same string on every node and in every field, and a piece whose bytes hash to another string is not that piece. A value at or under the inline limit is never cut (`defra.blob.inline`), so a piece listing names pieces only for a longer value: an upload of 307200 bytes to a field of the default sizes is cut into pieces, `GET /api/v0/collections/Recording/document/<docID>/blob/audio/pieces` lists each with the length the cut gave it, and those lengths add up to 307200. A piece shorter than the field's minimum is only a value's last piece, which is what remains after the cuts before it.

# `defra.piece.list`: The piece list names the pieces and their lengths

- **Parents:** ["defra.piece"]

A value's piece list is one DAG-CBOR map: the cut spec it was made with, the piece hash and the piece codec, and a flat array of entries, each an entry's hash and its byte length, in the value's order. The BLAKE3 hash of that map's bytes is the piece-list root. A 700 KiB value cut at the default sizes has a list of a few entries whose lengths add up to 700 KiB; the list is what a peer fetches first, so it learns every name and length of the value with one transfer. `GET /api/v0/collections/Recording/document/<docID>/blob/audio/pieces` answers that list, takes a `version` query parameter holding a commit CID as the range route does (`defra.piece.access.request`), and without it answers the document's current version's list; the piece-list root the node keeps for the value is the hash of exactly that list — a CIDv1 with the DAG-CBOR codec `0x71`, because the bytes it hashes are DAG-CBOR.

# `defra.piece.list.spec`: The list records the cut it was made with

- **Parents:** ["defra.piece.list"]
- **Scenarios:** []

A piece list is DAG-CBOR, a map whose keys sort canonically, holding the cut spec, the piece hash and the piece codec, and the entries. The spec is `{"c": "fastcdc", "v": 1, "i": 65536, "a": 131072, "x": 524288, "n": 1, "g": "fastcdc-2020"}` — cutter name, cutter version, minimum, average and maximum in bytes, normalization level and gear table id; the piece hash is `"blake3"` and the codec `85` (raw); an entry is `[hash, len]`, the 32 hash bytes as a CBOR byte string and the length an integer, and the layout version is `1`. A list with no entry at all is 75 bytes at the default spec, whose spec map is 53 bytes, and 69 at `@pieces(min: 4, avg: 4, max: 4)`, whose spec map is 47 bytes (`i`, `a` and `x` are each 3 bytes at 4096 instead of 5). An entry is its array header, its 32 hash bytes and its length as a CBOR integer, so an entry is 36 bytes for a length under 24, 37 for one from 24 to 255, 38 for one from 256 to 65535 and 40 for one of 65536 or more, while the `e` array's own header is 1 byte up to 23 entries, 2 from 24 to 255, 3 from 256 to 65535 and 5 from 65536: a 70000-byte value cut at `@pieces(min: 4, avg: 4, max: 4)`, which cuts at fixed 4096-byte boundaries, has 17 pieces of 4096 bytes and a last of 368, so its list is 69 + 18 × 38 = 753 bytes, the array header being 1 byte for 18 entries; the 8388608 pieces a 32 GiB value of 4096-byte pieces gives carry a 5-byte array header. A reader sizes a list from its entries rather than from a fixed figure per entry. The list that fixes the bytes exactly holds one entry, the 5-byte piece `hello` at the default spec, and is exactly 111 bytes —
`{"c": {"a": 131072, "c": "fastcdc", "g": "fastcdc-2020", "i": 65536, "n": 1, "v": 1, "x": 524288}, "e": [[h'ea8f163db38682925e4491c5e58d4bb3506ef8c14eb78a86e908c5624a67200f', 5]], "h": "blake3", "k": 85, "v": 1}` — whose BLAKE3 hash is the piece-list root. No cut of a 5-byte value makes that list, since a value at or under the inline limit is never cut (`defra.blob.inline`): it stands for the encoding of one entry under a spec, which is what a value's own list is made of, and a value's last piece may be shorter than the field's minimum, so the last entry of a real list is of whatever length the cut left. A list is refused unless its bytes are the canonical encoding of the list they read as, so one list has one root.

# `defra.piece.list.bound`: A range read uses only the list its version names

- **Parents:** ["defra.piece.list"]
- **Scenarios:** []

A value's piece-list root is committed with the value's `{hash, size}` in the field block the version links, or in the `_immutable` block for a plaintext `@immutable` Blob, which this requirement reads as its field block, not kept beside the document as a locator of its own, so a version names the one list its value was cut into. The pieces list route takes `version` as the range route does, so a node reading a named version fetches that version's list, checks its bytes against the root the version's field block carries, and then fetches the range. A list whose bytes hash to another root is refused before any range byte is read: the list answer is refused with `piece list root does not match the version's root. Version: <commit CID>, Expected: <root>, Got: <root>`, and no byte of the range is stored or returned. A list that does hash to the version's root still only holds names, so each piece is verified against the name the list gives it before it is stored or returned (`defra.piece.fetch.verify`), and so a piece of another version is refused the same way. A substituted list, a list of another value and a piece of another version are therefore all refused, and a range read returns only bytes of the version it named: with `Recording` `bae-<id>` moved from a 131072-byte `<A>` to a 262144-byte `<B>`, the `GET /api/v0/collections/Recording/document/bae-<id>/blob/audio/pieces?version=<A>'s commit>` request that a peer answers with a list of its own choosing (`<B>`'s) is refused with the error above before any range byte is read, and the same request answered with `<A>`'s list is used to fetch the range of `<A>`'s commit, which answers 206 with `<A>`'s bytes.

# `defra.piece.list.unknown`: A list of a cut this build does not have still reads

- **Parents:** ["defra.piece.list"]
- **Scenarios:** []

A list naming a cutter, version, normalization level or gear table this build does not have still reads: its entries, their offsets and every range read over them work as for any list, and the node serves the pieces it holds. Only a re-cut is refused, with `cannot re-cut a piece list cut by cutter <name> version <version> at normalization <level> over gear table <gear>`. A re-cut is an operation of the pieces crate rather than of a client: no API reaches it, so it is checked by that crate's unit tests and is not a testo scenario. The crate lands with #4284. Re-cutting a value whose list names `cutter "rampcdc" version 1` fails with `cannot re-cut a piece list cut by cutter rampcdc version 1 at normalization 1 over gear table fastcdc-2020`, and reading the value's first 1024 bytes still answers 206 with them.

# `defra.piece.list.frozen`: A cutter version and its list encoding are frozen

- **Parents:** ["defra.piece.list"]
- **Scenarios:** []

A cutter version is frozen: its boundaries, its gear table, its normalization level and its list encoding never change, so the roots of the pinned values in `crates/foundation/pieces/tests/golden/v1.txt` are the roots v1 gives forever. Another cut is a new version with its own fixture (`v2.txt`), never an edit to v1. That fixture and the crate holding it land with the pieces work (#4284), not here, so until then this requirement has no test to run.

# `defra.piece.same`: The same stored bytes give the same pieces and one `{hash, size}` everywhere

- **Parents:** ["defra.piece"]
- **Scenarios:** []

Two nodes that hold the same stored bytes under a field with the same sizes cut the same pieces and report the same `{hash, size}` and the same piece-list root. A value written in the clear has those same bytes on both nodes, so a value uploaded to one node and the same bytes uploaded to another give the same piece names in the same order and the same value, and a client that knows a value's hash on one node reads it from the other: `query { Recording { audio { hash size } } }` answers the same pair on both, and `GET /api/v0/collections/Recording/document/<docID>/blob/audio` with `Range: bytes=0-1023` answers 206 with the same 1024 bytes on both. A value written to an encrypted field is stored under a fresh nonce on each write, so two writes of the same plaintext are different stored bytes and are named as different pieces (`defra.piece.access.encrypted`), while their `{hash, size}` is one: two nodes that took such a value from each other carry the same stored bytes and so the same pieces, but two nodes that each wrote the same plaintext themselves carry different piece names and different lists, and a client reads the value from either by its `{hash, size}` through the ordinary read. The promise is therefore one of the stored bytes and the field's sizes: equal stored bytes under equal sizes give equal pieces, and the same plaintext alone does not.

# `defra.piece.edit`: An edit re-cuts only the pieces it touches

- **Parents:** ["defra.piece"]
- **Scenarios:** []

Two versions of a value that differ in one place share every piece whose bytes did not change, so a peer holding the old version fetches only the changed pieces and the new list. Inserting a byte in the middle of a 16 MiB value cut at the default sizes changes the pieces around the insertion, and the pieces before it keep their names, while the pieces after it keep theirs only where the cut realigns: a boundary follows the bytes around it, so the pieces between the change and the first boundary the changed bytes no longer reach are new, and the ones beyond that boundary are the old names again (`defra.piece.cut.restart`). A cut whose boundaries sit at fixed offsets never realigns: under `@pieces(min: 4, avg: 4, max: 4)` an insertion that is not a multiple of 4096 bytes moves every later boundary, so every piece after the insertion is new and only a change of a piece's own bytes leaves the later names alone. The reuse guarantee is therefore stated for a cut that follows content, and a test written from this requirement uses the default sizes rather than a fixed-size cut. No API edits a range of a stored value — a write sends whole bytes or names a `{hash, size}` (`defra.blob.write`) — so the re-cut is the pieces crate's own operation and is checked by its unit tests, not by a testo scenario; the crate lands with #4284. A re-cut uses the spec recorded in the old list (`defra.piece.list.spec`), not a default in code, so it cuts the same way whatever build runs it.

# `defra.piece.shared`: The same bytes in two documents are stored once

- **Parents:** ["defra.piece"]
- **Scenarios:** []

A piece is named by the hash of its bytes and that name is its storage key (`defra.piece.hash`), so two documents whose values share bytes share those pieces: a second write stores no piece the node already holds, and its list names the same names the first value's list does. Two `Recording` documents whose `audio` hold the same 307200 bytes have one piece list and one stored copy of each piece between them, whichever document was uploaded first; an edit of one document's value leaves the other's pieces where they are, and removing the other document's value removes no piece the first still names (`defra.piece.gc`). Serving a shared piece follows `defra.piece.access.owner` and `defra.piece.access.possession`: one stored copy answers for both documents, and each document reaches it as its own (`defra.blob.write.claim`).

# `defra.piece.offset`: A byte offset maps to its piece and back

- **Parents:** ["defra.piece"]
- **Scenarios:** []

A byte offset is found in the piece list as the piece that holds it, and that piece starts at the offset the list gives for it: the sum of the lengths of the pieces before it. In a list of lengths `[65536, 131072, 4096]`, offset `0` is the first byte of the first piece, offset `65536` the first byte of the second, and offset `200000` is 3392 bytes into the third, which starts at `196608` and ends at `200703`. `GET /api/v0/collections/Recording/document/<docID>/blob/audio` with `Range: bytes=200000-200000` answers 206 with `Content-Range: bytes 200000-200000/200704` and that one byte, read from the piece starting at `196608`.

# `defra.piece.stream`: Cutting runs as the bytes stream in

- **Parents:** ["defra.piece"]
- **Scenarios:** []

Cutting happens on the bytes as they arrive, so a value is never held whole in memory to be cut: an upload of a 4 GiB value holds at most one piece's bytes at a time, and the piece list grows as the pieces are made. The upload commits `{"hash": "<hash>", "size": 4294967296}` while the node's memory grows by less than 16 MiB, and `GET /api/v0/collections/Recording/document/<docID>/blob/audio/pieces` answers the list of every piece it made without the node ever holding the whole value.

# `defra.piece.value_log`: A piece is written once and not rewritten

- **Parents:** ["defra.piece"]
- **Scenarios:** []

A piece above a size threshold is stored outside the LSM tree in an append-only value log, so a compaction rewrites the bytes of no piece. This depends on value separation in the storage engine ([#3924](https://github.com/sourcenetwork/defradb.rs/issues/3924)): until the engine separates a large value from its key, compaction rewrites a piece's bytes as it does any other value's, and then a piece is written more than once. With separation, a compaction of a node holding a 4 GiB value writes no piece's bytes, and `GET /api/v0/collections/Recording/document/<docID>/blob/audio` with `Range: bytes=0-1023` answers 206 with the same 1024 bytes after it as before.

# `defra.piece.below_crdt`: Pieces and lists are not documents

- **Parents:** ["defra.piece"]
- **Scenarios:** []

A piece and a piece list have no DAG, no history and no merge, so writing a value adds no commits for them and no version of a piece can exist. A document with a Blob field has one commit for a create and one per update, whatever the number of pieces of the value it names: after `mutation { add_Recording(input: {title: "talk", audio: {hash: "<hash>", size: 307200}}) { _docID } }` over a value of 3 pieces, `query { Recording { _version { cid height } } }` lists one commit, and no query returns a piece as a document.
