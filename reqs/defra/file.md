# `defra.file`: A file field whose value is one root hash and a size

- **Parents:** ["defra"]
- **Status:** "proposed"

A video, a recording or a big PDF goes in a field of the `File` kind. Its value is `{root, size}`: `root` is a CIDv1 string (raw codec, BLAKE3 multihash) naming the piece list of the bytes, and `size` is the byte length of the whole value. The bytes live below the CRDT layer as pieces (`defra.piece`), so history, merge, replication and access control behave as they do for any other field. GraphQL returns the handle, never the bytes; the bytes come back by range (`defra.file.range`).

# `defra.file.value`: A file field reads back as a root and a size

- **Parents:** ["defra.file"]
- **Scenarios:** []

Adding `type Recording { title: String audio: File }` and then `mutation { add_Recording(input: {title: "talk", audio: {root: "bafkr4ifpcne3t5pzugtkaqcn5i3nzskjtpfslsnnyejlpte2spfoihzsmi", size: 307200}}) { audio { root size } } }` answers `{"audio": {"root": "bafkr4ifpcne3t5pzugtkaqcn5i3nzskjtpfslsnnyejlpte2spfoihzsmi", "size": 307200}}`, and `query { Recording { audio { root size } } }` answers the same pair. A create that leaves `audio` out reads back `"audio": null`, and an update that sets it to null reads back null. A field declared `audio: File!` follows the rules of every other non-null SDL field: a node that refuses those refuses it with `NonNull fields are not currently supported`.

# `defra.file.handle`: GraphQL returns the handle, never the bytes

- **Parents:** ["defra.file"]
- **Scenarios:** []

The members of a file field are `root` and `size`, plus `local` on a node that does not hold every piece (`defra.file.partial.local`). No selection over a file field returns its bytes: `query { Recording { audio { bytes } } }` fails with `Cannot query field "bytes" on type "File".`

# `defra.file.update`: A new root is a normal field update

- **Parents:** ["defra.file"]
- **Scenarios:** []

An update that names another root reads back that root and its size. After an `update_Recording` from `{root: <A>, size: 307200}` to `{root: <B>, size: 409600}`, `Recording { audio { root size } }` answers `{root: <B>, size: 409600}`, and `_version { delta }` still holds the commit that named `<A>`. Setting the field to null leaves no root, and `<A>` stays in the history too. A root change deletes nothing: the pieces `<A>` reaches go only when no version that names them is kept (`defra.piece.gc`).

# `defra.file.small`: A file smaller than its smallest piece is one piece

- **Parents:** ["defra.file"]
- **Scenarios:** []

There is no inline form: every file value is a root, whatever its size. A file shorter than its field's smallest piece is one piece whose length is the file's length. An upload of 10 bytes to a field with the default sizes answers `{"root": "<root>", "size": 10}`, and the value's piece list holds one entry of 10 bytes, named by the hash of exactly those bytes.

# `defra.file.empty`: An empty file has a fixed root

- **Parents:** ["defra.file"]
- **Scenarios:** []

An upload of zero bytes answers `{"root": "<root>", "size": 0}`, and that root is the hash of the empty piece list. It is a constant: two uploads of zero bytes, on one node or on two nodes, report the same root, and no value with bytes reports it.

# `defra.file.upload`: An upload streams its bytes

- **Parents:** ["defra.file"]
- **Status:** "proposed"

An upload over HTTP takes the file in parts, cuts and hashes the arriving bytes, stores the pieces, and only then makes the one small write that names the root.

# `defra.file.upload.parts`: An upload takes parts and commits the root

- **Parents:** ["defra.file.upload"]
- **Scenarios:** []

A write can name a root only after that root exists, so an upload commits the root before the write that names it. `POST /api/v0/files` with `{"collection": "Recording", "field": "audio", "size": 307200}` answers 201 `{"upload": "<id>", "received": 0}`. Each part is `PATCH /api/v0/files/<id>` with a `Content-Range` header and its bytes, answering 200 with how much arrived: `Content-Range: bytes 0-1048575/*` answers `{"upload": "<id>", "received": 1048576}`. `POST /api/v0/files/<id>/commit` answers 200 `{"root": "<root>", "size": 307200}`, and `add_Recording(input: {title: "talk", audio: {root: "<root>", size: 307200}})` then names it. A commit whose last part has not arrived answers 400 `{"error": "upload is not complete. Upload: <id>, Received: 1048576, Size: 307200"}` and names nothing.

# `defra.file.upload.resume`: An interrupted upload resumes and commits once

- **Parents:** ["defra.file.upload"]
- **Scenarios:** []

An upload whose connection drops after some of its parts are sent resumes from what it sent and commits once, when the last part arrives. `GET /api/v0/files/<id>` answers `{"upload": "<id>", "received": 2097152, "size": 3072000}`, a `PATCH` with `Content-Range: bytes 2097152-3071999/*` completes it, and the commit answers its root. A second `POST /api/v0/files/<id>/commit` answers 409 `{"error": "upload already committed. Upload: <id>"}`, and that one root is named once.

# `defra.file.upload.memory`: An upload holds one piece in memory

- **Parents:** ["defra.file.upload"]
- **Scenarios:** []

An upload keeps one piece in memory at a time, so its memory follows the piece and not the size of the value: an upload of a 4 GiB value to a field with the default sizes grows the node's memory by about one piece, not by 4 GiB.

# `defra.file.upload.stall`: A write stall delays an upload, it does not fail it

- **Parents:** ["defra.file.upload"]
- **Scenarios:** []

An upload whose writes meet a full write queue waits for it and goes on: the part's answer comes later than usual and is still 200 with the bytes it received, no part answers 5xx, and the upload finishes with its root. A stall delays an upload and never fails it.

# `defra.file.upload.abort`: An aborted upload names no root

- **Parents:** ["defra.file.upload"]
- **Scenarios:** []

`DELETE /api/v0/files/<id>` answers 204 and leaves every document as it was, and a `GET /api/v0/files/<id>` after it answers 404 `{"error": "upload not found: <id>"}`. An upload whose connection closes and is not resumed within its idle age ends the same way. The pieces it stored are named by no root and are collected by a later sweep (`defra.piece.gc.aborted`).

# `defra.file.writer`: The embedded API and the FFI write a file through a stream

- **Parents:** ["defra.file"]
- **Scenarios:** []

The embedded Rust API and the C API write a file field through a writer that takes the bytes in chunks and answers the root when it ends, and the reader of `defra.file.range.reader` reads them back. For the same bytes and the same field sizes, the embedded writer, the FFI writer and an HTTP upload name the same root, so a value an app wrote and the same value uploaded over HTTP are one value a peer serves once.
