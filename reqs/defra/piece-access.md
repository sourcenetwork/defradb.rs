# `defra.piece.access`: Serving a piece only to a peer allowed to read its document

- **Parents:** ["defra.piece"]
- **Status:** "proposed"

Pieces are content-addressed, so anyone who learned a hash could ask for it. A piece is never more readable than the document that names it: a request is checked against that document's own access rules before any piece is served, and only pieces reachable from the named version's value are served. A peer reads a value by range at `GET /api/v0/collections/<C>/document/<docID>/blob/<field>` with a `Range` header, and names the version it wants in a `version` query parameter (`defra.piece.access.request`); there is no route that answers a piece by name.

# `defra.piece.access.request`: A request names the document, field, version and range

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A peer asks for a range of a document's Blob field by naming the document, the field, the version and the byte range, and never asks for a piece by its hash alone. The request is the read of `defra.blob.range.http` with `version` added: `GET /api/v0/collections/Recording/document/bae-<id>/blob/audio?version=<commit CID>` with `Range: bytes=0-131071` is answered 206 with those bytes and `Content-Range: bytes 0-131071/262144`, so the asking node learns nothing of the value from a name it already holds. Without the parameter the version is the document's current one. A peer that sends exactly that request receives the value's first 131072 bytes, and the same request with `Range: bytes=131072-262143` receives the next 131072. The caller's range is the only range it names; a node fetching the pieces under it asks peers for whole pieces, as `defra.piece.fetch.verify` says, and cuts the caller's slice out of them. That fetch is told apart by the `bytes=stored` parameter beside `version`: with it the peer answers the stored bytes the range covers, over stored offsets, which for an encrypted field is the ciphertext and for any other field the same bytes the plain read would give, and the bounds, the `416` check and the `Content-Range` total of that answer are the stored length's (`defra.blob.range.stored`); without it the request is the plain value read of `defra.blob.range.http`, with `version` optional. No other part of the request differs, so the parameter is what a peer reads to choose its answer.

# `defra.piece.access.bare_hash`: A bare piece hash in a request is refused

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A request that names a piece by its hash without a document, field and version is refused with 404 and `{"error": "a piece name alone is not a request. Name the document, field, version and range"}` and serves no bytes, so a node never answers for a piece from its name alone. A peer that asks for `GET /api/v0/pieces/bafkr4i...` gets that 404 and no bytes, and the piece stays unserved. The piece name is not a route, so a node that does not know the name answers the same 404 as one that holds the piece.

# `defra.piece.access.check`: Access to the document is checked before a piece is served

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A request from a peer with read access to the document gets the range it asked for. A request from a peer with none is refused before any piece is read: a reader that reads `Recording` gets the bytes of `GET /api/v0/collections/Recording/document/<docID>/blob/audio` with `Range: bytes=0-1023`, and a peer without it is refused with `document not found or not authorized: <docID>` while the node serves it the same bytes of another document.

# `defra.piece.access.every_version`: Every version of the document is checked

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A peer refused access to a document is refused its Blob range on every version of it, since the refusal is the document's and not the version's; a refusal that comes from the range itself stays with that version. After `mutation { update_Recording(docID: "bae-<id>", input: {title: "talk", audio: {hash: "<B>", size: 262144}}) { _docID } }` moved `audio` from a 131072-byte `<A>` to a 262144-byte `<B>`, a reader without access to the document has its `GET /api/v0/collections/Recording/document/bae-<id>/blob/audio?version=<the commit that named <A>>` with `Range: bytes=0-1023` and the same request naming `<B>`'s commit both refused with `document not found or not authorized: bae-<id>`, and neither request serves a byte; the same reader once granted access gets 416 with `Content-Range: bytes */131072` for `Range: bytes=131072-262143` on `<A>`'s version and 206 for those bytes on `<B>`'s, since the range is the version's and the refusal is the document's.

# `defra.piece.access.reachable`: Only pieces of the named version's value are served

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A request that names a version is answered from the pieces that version's value reaches, and a piece that is not reachable from it is not served. A peer asks for a version whose `audio` is `{hash: "<A>", size: 131072}`, holds both `<A>` and a later `<B>` of 262144 bytes, and receives the 131072 bytes of `<A>`: its `GET /api/v0/collections/Recording/document/bae-<id>/blob/audio?version=<the commit that named <A>>` with `Range: bytes=0-131071` is answered 206 with exactly those bytes, which are the upload of `<A>` joined and not the first 131072 of `<B>`, so a peer that holds both values cannot be made to read one through the other's version.

# `defra.piece.access.owner`: The block-ownership index names the piece's document

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

The index from a piece to the documents that name it answers which documents a piece belongs to, so a request is checked against a document that does name the piece. An entry is written only when the pieces become that document's — uploaded by its writer, fetched from a peer by a request naming it, or recorded for it when its writer named a value it was already entitled to read (`defra.blob.write.claim`) — so bytes a node holds for one document are never silently taken as another's. A piece two documents share is served to a reader of either, and refused to a reader of neither; a piece no document names belongs to none and is served to nobody. With two `Recording` documents whose `audio` holds the same value, a reader of either document gets `Range: bytes=0-1023` back with 206, a reader of neither is refused with `document not found or not authorized: <docID>`, and a request naming an aborted upload's piece is refused the same way.

# `defra.piece.access.possession`: Only pieces received for that document are served for it

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A node serves a range for a document only from pieces that are that document's: pieces its writer uploaded, pieces fetched from a peer by a request naming this document, or pieces recorded for it when its writer named a value it could already read (`defra.blob.write.claim`), which is how a writer entitled to a value attaches it without uploading it again. The record names only pieces the node holds — the ones already local, or for a re-cutting claim the ones the write itself just made — so the write's answer never needs a fetch; a read of the value afterwards fetches whatever piece is missing, as any read does, and answers 503 when no peer holds it. A claim whose naming field stores the value differently from the source names, in place of the source value's pieces, the pieces the naming field makes of the same plain bytes: a field encrypted under the naming document's key cannot record another document's ciphertext, a field with other `@pieces` sizes cannot record a cut those sizes did not make, and all of that makes the write re-cut the plain bytes so a writer never records ciphertext or a cut a reader of its document could not use. Only a claim where the naming field stores the value as the source does writes no piece at all. That re-cut reads the source value's plain bytes, which the node can read because the writer may read the source document, so it is the one claim that writes pieces and the one that can be refused for want of them: the claim is admitted only when every piece of the source value is on this node already, and is refused with `cannot claim a value stored differently whose pieces are not local. Hash: <hash>` otherwise, since the write never fetches a piece (`defra.blob.write.claim`); a writer that reads the value first has those pieces and claims it afterwards. The pieces it writes are named by the commit the write makes, so a discarded transaction leaves them named by no kept version and a later sweep removes them (`defra.piece.gc`). Bytes received for another document are not this document's, however identical they are, and a read that needs them fetches the pieces naming this document (`defra.piece.fetch.partial`) rather than reading another document's: on a node holding `Recording` `bae-a` whose `audio` came from a peer that never sent its pieces, and the same bytes for `bae-b`, `GET /api/v0/collections/Recording/document/bae-a/blob/audio` with `Range: bytes=0-1023` fetches the pieces for `bae-a` and answers 206 once they arrive, or answers 503 `{"error": "not available offline. Field: Recording.audio, Version: <commit CID>"}` when no peer holds them. A writer that names a value it can read makes it its own document's at once, so the write's answer needs no fetch where its field stores the value as the source does: identity B reads A's document, names A's hash in a `Recording` of its own, and `Range: bytes=0-1023` over B's document answers 206 with those bytes with no peer involved where the value is in the clear and the two fields store it alike, since the pieces A's document holds are the ones B's document names.

# `defra.piece.access.refused`: A refusal is a clear refusal

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A refused request is answered with a refusal, not with an empty range: `document not found or not authorized: <docID>`. A peer that reads 0 bytes cannot tell a refused range from an empty one, so it keeps trying; a refusal ends the request. A peer without read access that sends `GET /api/v0/collections/Recording/document/bae-<id>/blob/audio` with `Range: bytes=0-1023` receives that text and no bytes, its request ends instead of returning an empty range, and a reader with access that sends the same request receives 1024 bytes back.

# `defra.piece.access.revoked`: A revoked reader loses pieces it already knows

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

A reader whose access to a document is revoked is refused that document's pieces after the revocation, including a piece whose hash it already knows. A reader that read `audio` and was then revoked is refused its next `Range: bytes=0-1023` request with `document not found or not authorized: <docID>`, and the same request from a reader that still holds access answers 206 with those bytes, so the piece stays on the node.

# `defra.piece.access.encrypted`: An encrypted field's pieces leak nothing

- **Parents:** ["defra.piece.access"]
- **Scenarios:** []

The pieces of an encrypted field cannot be read without that field's key, so a piece served by mistake reveals nothing of the value. A value's `{hash, size}` is over its plain bytes (`defra.blob.identity.hash`), so the same plaintext under two field keys reports one `{hash, size}`; the bytes the node stores for it are not those, and the pieces are cut and named over the stored bytes, since a piece is named by the hash of what it holds (`defra.piece.hash`). Encryption writes a fresh nonce with every value, so those stored bytes differ per write, and the stored length is the plain length plus 12 bytes of nonce in front and 16 bytes of tag behind: 131072 plain bytes written through two different field keys at `@pieces(min: 4, avg: 4, max: 4)` store 131100 bytes each, so cut at fixed 4096-byte boundaries each is 32 pieces of 4096 bytes and a last of 28, 33 piece names each, and the two writes share none of them. A peer that receives a piece without the key gets bytes that do not decrypt, and the only thing a name or a length tells it is how long the stored value is, which is the plain length plus 28, the 12 nonce bytes and the 16 tag bytes. A peer with the key reads the value back whole, byte for byte, through the ordinary read. A range of an encrypted field is named in plain bytes and reaches the pieces by a fixed shift: the nonce is a 12-byte prefix of the stored bytes, so plain byte `p` under the value's size is stored byte `p + 12` and lives in the piece the list places that stored byte in, which is the piece whose offset range holds `p + 12`; the range, its length, the `Content-Range` total and the `416` figure all use the plain length, while the list's lengths add up to the stored length. `Range: bytes=1000-2000` over the 131072-byte value above is stored bytes 1012 to 2012, all inside the first 4096-byte piece, and answers 206 with the 1001 plain bytes and `Content-Range: bytes 1000-2000/131072`; `Range: bytes=131000-131071` is stored bytes 131012 to 131083, which spans the last 4096-byte piece and the 28-byte one after it, and reads the first piece as well for the nonce, which is the exception `defra.blob.range.pieces` states for an encrypted field. A range read of an encrypted field is not authenticated against the field's key, since the tag covers the whole stored value and sits in its last 16 bytes, stored bytes 131084 to 131099 of this example, inside the 28-byte last piece: a read that answers a range out of one piece never holds the tag and cannot check it, and fetching the last piece to check it would break `defra.blob.range.pieces` for every range that ends before the value does. What such a read does check is each piece against its own name as it arrives (`defra.piece.fetch.verify`) and the list against the root the version's field block carries (`defra.piece.list.bound`), so bytes changed in a piece are refused before any of them is decrypted and a substituted list is refused before it selects a byte, while the tag is checked when the whole value is read: a whole read of an encrypted value streams plaintext and checks the tag at the end, and withholds the value's last plaintext chunk until the tag verifies, so a tag that does not match ends the response short, as `defra.blob.range.mid_stream` says, and the client sees a cut-off body rather than a `decryption failed` status. That holds whatever the length, including a plain length of 4096k − 12 where the tag sits alone in a trailing piece: 131060 plain bytes at `@pieces(min: 4, avg: 4, max: 4)` store 131088 bytes, 32 pieces of 4096 bytes that hold every plaintext byte and a 33rd piece of the tag's 16 bytes, and the withheld chunk is what keeps the body short of its `Content-Length: 131060`. That streamed tag check is new behaviour: today's decryption is a single call over the whole buffer.
