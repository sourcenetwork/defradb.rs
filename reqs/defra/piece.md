# `defra.piece`: Content-defined pieces and the piece list

- **Parents:** ["defra"]
- **Status:** "proposed"

A value's bytes are cut where the content says, each piece is named by the hash of its own bytes, and a flat piece list names the pieces in order with their lengths. The list's own hash is the value's root. Pieces and lists sit below the CRDT layer: they have no DAG, take no merge and are never edited, and a new version of a value adds pieces and reuses the ones that did not change.

# `defra.piece.cut`: Pieces are cut at content-defined boundaries

- **Parents:** ["defra.piece"]
- **Scenarios:** []

Bytes are cut with FastCDC at a boundary that follows a rolling hash of nearby bytes rather than an offset, using the field's own sizes (`defra.file.pieces`): a minimum of 64 KiB, a target of 128 KiB and a maximum of 512 KiB unless the field declares others with `@pieces`. So no piece is shorter than the minimum or longer than the maximum, except the last piece of a value, which is what remains.

# `defra.piece.hash`: A piece is named by the hash of its bytes

- **Parents:** ["defra.piece"]
- **Scenarios:** []

Each piece is a content-addressed value named by its BLAKE3 hash, written as a CIDv1 string with the raw codec and the BLAKE3 multihash, and that string is both its storage key and its transfer name. A peer verifies a piece as it arrives by hashing it and comparing. The bytes `hello` are named `bafkr4i...`, the same string on every node, and a piece whose bytes hash to another string is not that piece.

# `defra.piece.list`: The piece list names the pieces and their lengths

- **Parents:** ["defra.piece"]
- **Scenarios:** []

A value's piece list is a flat list of entries, each a piece's name and its byte length, in the value's order, and the hash of that list is the value's root. A 700 KiB value cut at the default sizes has a list of a few entries whose lengths add up to 700 KiB; the list is what a peer fetches first, so it learns every name and length of the value with one transfer.

# `defra.piece.same`: The same bytes give the same pieces and root everywhere

- **Parents:** ["defra.piece"]
- **Scenarios:** []

Two nodes that hold the same bytes under a field with the same sizes cut the same pieces and report the same root. A value uploaded to one node and the same bytes uploaded to another give the same piece names in the same order and the same root, so a client that knows the root on one node reads the value from the other.

# `defra.piece.edit`: An edit re-cuts only the pieces it touches

- **Parents:** ["defra.piece"]
- **Scenarios:** []

Two versions of a value that differ in one place share every piece whose bytes did not change, so a peer holding the old version fetches only the changed pieces and the new list. Inserting a byte in the middle of a 16 MiB value changes the pieces around the insertion, and the pieces before it and after it keep their names.

# `defra.piece.offset`: A byte offset maps to its piece and back

- **Parents:** ["defra.piece"]
- **Scenarios:** []

A byte offset is found in the piece list as the piece that holds it, and that piece starts at the offset the list gives for it: the sum of the lengths of the pieces before it. In a list of lengths `[65536, 131072, 4096]`, offset `0` is the first byte of the first piece, offset `65536` the first byte of the second, and offset `200000` the first byte of the third, which starts at `196608`.

# `defra.piece.stream`: Cutting runs as the bytes stream in

- **Parents:** ["defra.piece"]
- **Scenarios:** []

Cutting happens on the bytes as they arrive, so a value is never held whole in memory to be cut: an upload of a 4 GiB value holds at most one piece's bytes at a time, and the piece list grows as the pieces are made.

# `defra.piece.value_log`: A piece is written once and not rewritten

- **Parents:** ["defra.piece"]
- **Scenarios:** []

A piece above a size threshold is stored outside the LSM tree in an append-only value log, so a compaction rewrites the bytes of no piece. This depends on value separation in the storage engine ([#3924](https://github.com/sourcenetwork/defradb.rs/issues/3924)): until the engine separates a large value from its key, compaction rewrites a piece's bytes as it does any other value's, and then a piece is written more than once.

# `defra.piece.below_crdt`: Pieces and lists are not documents

- **Parents:** ["defra.piece"]
- **Scenarios:** []

A piece and a piece list have no DAG, no history and no merge, so writing a value adds no commits for them and no version of a piece can exist. A document with a file field has one commit for a create and one per update, whatever the number of pieces of the value it names, and no query returns a piece as a document.
