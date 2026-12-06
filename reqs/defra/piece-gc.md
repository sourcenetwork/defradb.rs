# `defra.piece.gc`: Removing the pieces no kept version names

- **Parents:** ["defra.piece"]
- **Status:** "proposed"

An aborted upload, an update that replaces a value, a merge that loses and a delete all leave pieces behind that no version the node still keeps names. A sweep keeps every piece and list a kept version names and removes the rest, so a node's disk follows the values it keeps rather than the writes it has seen. A kept version never loses a piece, so no read fails because a sweep ran.

# `defra.piece.gc.sweep`: A sweep removes the pieces and lists no kept version names

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

`POST /api/v0/pieces/gc` answers 200 `{"removed": <count>}` once the sweep has ended, and the count is the pieces and lists it removed. An upload of 10 bytes whose connection closed and was never resumed leaves one piece and one list that no root names, so the request answers 200 `{"removed": 2}`, and the same request straight after answers 200 `{"removed": 0}`.

# `defra.piece.gc.keeps`: A sweep removes nothing a kept version names

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

A sweep of a node holding live values and one aborted upload removes the upload's pieces and none of the pieces the documents name: with two `Recording` documents whose `audio` values are named by their kept versions and an aborted upload beside them, `POST /api/v0/pieces/gc` answers 200 `{"removed": 2}`, and a `Range: bytes=0-1023` request over each document answers 206 with the same bytes it answered before the sweep.

# `defra.piece.gc.aborted`: An aborted upload's pieces are removed

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

An upload that is aborted, and one whose connection closes and is not resumed within its idle age, leave pieces and a list that no root names, and a sweep removes them. `POST /api/v0/files` for 10 bytes answers 201, `DELETE /api/v0/files/<id>` answers 204, and `POST /api/v0/pieces/gc` then answers 200 `{"removed": 2}`. The upload stays gone: `GET /api/v0/files/<id>` answers 404 `{"error": "upload not found: <id>"}`, and no document answers a range of the bytes it sent. A sweep is not what ends the upload, so a sweep before the abort removes none of its pieces.

# `defra.piece.gc.replaced`: A replaced value's pieces go once no kept version names them

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

A value an update replaced keeps its pieces while a version that names its root is kept, and loses them once none is. With `Recording` holding `{"title": "talk", "audio": {root: <A>, size: 10}}` updated to `{root: <B>, size: 20}`, `POST /api/v0/pieces/gc` answers 200 `{"removed": 0}` while both commits are kept. After `POST /api/v0/collections/Recording/history/prune` answers `{"count": 1}` and removes the commit that named `<A>`, the same request answers 200 `{"removed": 2}` for `<A>`'s piece and its list, and a read of that version then fails with `document <docID> cannot be read at a commit: its history was pruned to the collection's @retention depth (commit <cid> is gone); read it without a cid`.

# `defra.piece.gc.retention`: A version kept in history keeps its pieces

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

Every version the node still keeps names its pieces, so the window a `@retention` depth leaves is never swept away. With the update above and no prune, `POST /api/v0/pieces/gc` answers 200 `{"removed": 0}`, and `Recording(cid: "<the commit that named <A>>") { audio { root size } }` answers `{root: <A>, size: 10}` after the sweep, read from the pieces it names. With `@retention(maxDepth: 2)` on `Recording` and two updates, the sweep removes nothing until a prune removes a commit that named a root.

# `defra.piece.gc.pinned`: A pinned value's pieces stay although no version names it

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

A pin holds a value whole, so a sweep removes none of its pieces: with the value of `<A>` pinned, its document updated to `<B>` and its collection pruned so that no kept commit names `<A>`, `POST /api/v0/pieces/gc` answers 200 `{"removed": 0}`, `Recording(cid: "<the commit that named <A>>") { audio { root size } }` is refused as a pruned version is, and `Recording { audio { root size local } }` still answers `local: true` for `<B>`. The pin's own value reads whole on a node with no peer connected (`defra.file.partial.pinned`), and releasing the pin lets the next sweep remove what it held.

# `defra.piece.gc.streaming`: A sweep during an upload removes none of its pieces

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

The pieces of an upload still arriving are held until it commits or aborts, so a sweep between its parts removes none of them. With two of three parts arrived, `POST /api/v0/pieces/gc` answers 200 `{"removed": 0}`, the last `PATCH` answers 200, `POST /api/v0/files/<id>/commit` answers 200 `{"root": "<root>", "size": <size>}`, and a `Range: bytes=0-<size-1>` request over the value answers 206 with every byte the upload sent.

# `defra.piece.gc.interrupted`: A sweep stopped part way loses nothing

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

A sweep that stops before it ends removes the pieces it reached and keeps every piece a kept version names, and the next sweep removes the rest and removes nothing twice. With an aborted upload of 10 bytes leaving a piece and its list, a first request answers 200 `{"removed": 1}`, the next answers 200 `{"removed": 1}`, and the one after answers 200 `{"removed": 0}`, while every document reads as it did before the first of them.

# `defra.piece.gc.when`: When a sweep runs, and who may ask for one

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

An operator runs a sweep with `POST /api/v0/pieces/gc`, which is checked against the node permission of a collection truncate before the node looks at anything: an identity without it is refused with `not authorized to perform operation. Permission: truncate-collection`, whether or not there is anything to remove. A request naming a transaction in `x-defradb-tx` fails with `piece sweep cannot run in a transaction`. The node also sweeps on its own schedule when its configuration turns that on, which it is not by default, and a value's pieces are as reachable to a read after such a sweep as after one an operator asked for. Where a removed piece sits in the value log, its space comes back only when that log reclaims it, so a sweep and the log's own cleanup are two steps of one reclamation (`defra.piece.value_log`).
