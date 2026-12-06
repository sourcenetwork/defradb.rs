# `defra.piece.access`: Serving a piece only to a peer allowed to read its document

- **Parents:** ["defra.piece"]
- **Status:** "proposed"

Pieces are content-addressed, so anyone who learned a hash could ask for it. A piece is never more readable than the document that names it: a request is checked against that document's own access rules before any piece is served, and only pieces reachable from the named version's root are served.

# `defra.piece.access.request`: A request names the document, field, version and range

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A peer asks for a range of a document's file field by naming the document, the field, the version and the byte range, and never asks for a piece by its hash alone. A request is `{"docID": "bae-<id>", "field": "audio", "version": "<commit CID>", "range": {"start": 0, "end": 131071}}` and is answered with those bytes, so the asking node learns nothing of the value from a name it already holds.

# `defra.piece.access.bare_hash`: A bare piece hash in a request is refused

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A request that names a piece by its hash without a document, field and version is refused with `a piece name alone is not a request. Name the document, field, version and range` and serves no bytes, so a node never answers for a piece from its name alone.

# `defra.piece.access.check`: Access to the document is checked before a piece is served

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A request from a peer with read access to the document gets the range it asked for. A request from a peer with none is refused before any piece is read: a reader that reads `Recording` gets the bytes of `GET /api/v0/collections/Recording/document/<docID>/file/audio` with `Range: bytes=0-1023`, and a peer without it is refused with `not authorized to read document: <docID>` while the node serves it the same bytes of another document.

# `defra.piece.access.every_version`: Every version of the document is checked

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A peer that is refused a range of one version of a document is refused the same range of every other version of it. After an update of `audio` from root `<A>` to root `<B>`, a refused reader is refused the range with `version: <A>` and with `version: <B>`, and neither request serves a byte.

# `defra.piece.access.reachable`: Only pieces of the named version's root are served

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A request that names a version is answered from the pieces that version's root reaches, and a piece that is not reachable from that root is not served. A request naming the version whose root is `<A>` is answered with the bytes `<A>` reaches and never with a piece only `<B>` reaches, so a peer that holds both values cannot be made to read one through the other's version.

# `defra.piece.access.owner`: The block-ownership index names the piece's document

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

The index from a piece to the documents that name it answers which documents a piece belongs to, so a request is checked against a document that does name the piece. A piece two documents share is served to a reader of either, and refused to a reader of neither; a piece no document names belongs to none and is served to nobody.

# `defra.piece.access.refused`: A refusal is a clear refusal

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A refused request is answered with a refusal that says access was denied, not with an empty range: `not authorized to read document: <docID>`. A peer that reads 0 bytes cannot tell a refused range from an empty one, so it keeps trying; a refusal ends the request.

# `defra.piece.access.revoked`: A revoked reader loses pieces it already knows

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A reader whose access to a document is revoked is refused that document's pieces after the revocation, including a piece whose hash it already knows. A reader that read `audio` and was then revoked is refused its next request with `not authorized to read document: <docID>`, and the piece stays on the node for the readers that still hold access.

# `defra.piece.access.chunk`: A chunk document inherits its source's access

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A chunk document that points at a range of a file follows access to that file, so access to a scene or a passage follows access to the value it comes from. A reader that may read a document holding such a chunk may read the chunk, and a reader that may not is refused the chunk like the file's own bytes.

# `defra.piece.access.encrypted`: An encrypted field's pieces leak nothing

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

The pieces of an encrypted field cannot be read without that field's key, so a piece served by mistake reveals nothing of the value. With `audio` encrypted, a node that serves a piece's bytes to a peer without the key gives it bytes that are not the plain bytes of the value, and neither the piece's name nor its length tells the peer what the value says.
