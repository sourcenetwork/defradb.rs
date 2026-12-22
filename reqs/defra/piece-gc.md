# `defra.piece.gc`: Removing the pieces no kept version names

- **Parents:** ["defra.piece"]
- **Status:** "proposed"

An aborted upload, an update that replaces a value, a merge that loses, and a purge that removes a document's blocks all leave pieces behind that no version the node still keeps names. A delete alone leaves none: it is a soft delete, so the deleted document's versions keep naming its pieces until its history is pruned or purged (`defra.acp.deleted_history`, `defra.purge.history`), and a sweep after it removes nothing of them. A sweep keeps every piece and list a kept version's value names and removes the rest, so a node's disk follows the values it keeps rather than the writes it has seen. A kept version never loses a piece, so no read fails because a sweep ran. The examples below write to `audio` declared `@pieces(min: 4, avg: 4, max: 4)`, which cuts at fixed 4096-byte boundaries, so a value's piece count follows from its size: a 131072-byte value is 32 pieces, and with its list that is 33 values to remove. A value at or under the inline limit (`defra.blob.inline`) is cut into nothing, so no example here uses one; a committed upload of such a value waits with the upload, as `defra.piece.gc.committed` says. Every value in these examples is bytes of its own, so its 32 pieces are 32 stored pieces and not one piece named 32 times (`defra.piece.shared`).

# `defra.piece.gc.sweep`: A sweep removes the pieces and lists no kept version's value names

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

`POST /api/v0/pieces/gc` answers 200 `{"removed": <count>}` once the sweep has ended, and the count is the pieces and lists it removed. An upload of 131072 bytes whose parts all arrived and whose commit was never sent holds its pieces as an upload still arriving does (`defra.piece.gc.streaming`), so a sweep sent straight after its last part answers 200 `{"removed": 0}`; once the idle age of `defra.blob.upload.abort` has passed without further activity on it, the upload has ended and leaves 32 pieces and one list that no kept version names, so the request answers 200 `{"removed": 33}`, and a second sweep straight after answers 200 `{"removed": 0}`.

# `defra.piece.gc.keeps`: A sweep removes nothing a kept version names

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

A sweep of a node holding live values and one aborted upload removes the upload's pieces and none of the pieces the documents name: with two `Recording` documents whose `audio` values are named by their kept versions and an aborted upload of 131072 bytes beside them, `POST /api/v0/pieces/gc` answers 200 `{"removed": 33}`, and a `Range: bytes=0-1023` request over each document answers 206 with the same bytes it answered before the sweep. A piece one kept version still references is kept whatever became of the others: with two `Recording` documents that share a piece and one of them deleted, `POST /api/v0/pieces/gc` answers 200 `{"removed": 0}` and the surviving document answers `Range: bytes=0-1023` with 206, since a delete keeps the deleted document's versions and a piece is collected only once no kept version references it (`defra.piece.shared`). A sweep after a delete therefore removes nothing of the deleted document's value, and the shared piece stays as long as either document still has a kept version naming it: once a purge drops the deleted document's blocks or a prune drops the versions that name them, a sweep removes the pieces and the list that document's value no longer shares with a kept version.

# `defra.piece.gc.aborted`: An aborted upload's pieces are removed

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

An upload that is aborted, and one with no activity for its idle age, leave pieces and a list that no kept version's value names, and a sweep removes them. `POST /api/v0/blobs` for 131072 bytes answers 201, its parts sent as `PATCH /api/v0/blobs/<id>` answer 200 with every byte received, `DELETE /api/v0/blobs/<id>` answers 204, and `POST /api/v0/pieces/gc` then answers 200 `{"removed": 33}` for the 32 pieces and the one list. The upload stays gone: `GET /api/v0/blobs/<id>` answers 404 `{"error": "upload not found: <id>"}`, and no document answers a range of the bytes it sent. A sweep is not what ends the upload, so a sweep before the abort removes none of its pieces.

# `defra.piece.gc.replaced`: A replaced value's pieces go once no kept version names them

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

A value an update replaced keeps its pieces while a version that names it is kept, and loses them once none is. With `Recording` holding `{"title": "talk", "audio": {hash: <A>, size: 131072}}` updated to `{hash: <B>, size: 131072}`, `POST /api/v0/pieces/gc` answers 200 `{"removed": 0}` while both commits are kept. After `POST /api/v0/collections/Recording/history/prune` answers `{"count": 1}` and removes the commit that named `<A>`, the same request answers 200 `{"removed": 33}` for `<A>`'s 32 pieces and its list, and a read of that version then fails with `document <docID> cannot be read at a commit: its history was pruned to the collection's @retention depth (commit <cid> is gone); read it without a cid`.

# `defra.piece.gc.retention`: A version kept in history keeps its pieces

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

Every version the node still keeps names its pieces, so the window a `@retention` depth leaves is never swept away. With the update above and no prune, `POST /api/v0/pieces/gc` answers 200 `{"removed": 0}`, and `Recording(cid: "<the commit that named <A>>") { audio { hash size } }` answers `{hash: <A>, size: 131072}` after the sweep, read from the pieces it names. With `@retention(maxDepth: 2)` on `Recording` and two updates, the sweep removes nothing until a prune removes a commit that named a value. A version's inline bytes go with the version the same way (`defra.blob.inline`): they live in its field's block, so the prune that removes that block removes them (`defra.retention.prune`) and no sweep has anything to remove for them either before or after.

# `defra.piece.gc.streaming`: A sweep during an upload removes none of its pieces

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

The pieces of an upload still arriving are held until it commits or aborts, so a sweep between its parts removes none of them. With 2 of the 32 pieces in and the rest of the parts still to come of an upload of 131072 bytes, `POST /api/v0/pieces/gc` answers 200 `{"removed": 0}`, the remaining parts answer 200, `POST /api/v0/blobs/<id>/commit` answers 200 `{"hash": "<hash>", "size": 131072}`, and after `add_Recording(input: {title: "talk", audio: {hash: "<hash>", size: 131072}})` names the value, a `Range: bytes=0-131071` request over it answers 206 with every byte the upload sent.

# `defra.piece.gc.committed`: A committed upload's pieces wait for a version to name them

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

A write can name a hash only once an upload committed it (`defra.blob.write.claim`), so a value's pieces exist before any version names them. A committed upload's pieces are held as the pieces of one still arriving are held, and a sweep between the commit and the write that attaches the value removes none of them: `POST /api/v0/blobs` for 131072 bytes, its parts and a commit answering 200 `{"hash": "<hash>", "size": 131072}`, `POST /api/v0/pieces/gc` then answers 200 `{"removed": 0}`, and the `add_Recording(input: {title: "talk", audio: {hash: "<hash>", size: 131072}})` that follows stores its document with `local: true`. The hold is the upload's own, not the value's: a kept version naming the value ends the hold of the upload that version's writer named the value from, and a second writer's upload of the same bytes keeps its hold until its own version names the value or its own idle age passes, so a prune of the first writer's version cannot sweep pieces the second upload still needs. A write names `{hash, size}` and never an upload, so where one identity holds two committed uploads of the same bytes a version it writes ends both holds at once, not one of them: identity A uploads 131072 bytes and commits, uploads the same 131072 bytes again and commits, then adds a `Recording` naming the hash; both holds end and the pieces stay, since a kept version names them, so `POST /api/v0/pieces/gc` answers 200 `{"removed": 0}` and the document reads every byte. Nothing is left unheld that a version does not name, so releasing both is safe, and what the identity may do later turns on the pieces rather than on an upload: once that version is pruned, `POST /api/v0/pieces/gc` answers 200 `{"removed": 33}` for the 32 pieces and the list — 33 and not 66, since the two uploads stored one set of names — and a later write from A naming that hash is refused with `value not held by this writer. Hash: <hash>` (`defra.blob.write.claim`). Where another identity's upload of the same bytes is still held, the prune removes none of them and the sweep answers 200 `{"removed": 0}` until that upload's own idle age passes, when the same sweep answers 200 `{"removed": 33}`. A write staged in an explicit transaction is not a version yet, so each open transaction that stages a write holds on its own every piece that write names or creates, the pieces a re-cutting claim writes included (`defra.blob.write.claim`), beside the upload's hold and independently of every other transaction: while such a transaction is open, a sweep removes none of the pieces it holds and the upload's idle age neither ends its hold nor is counted against it. Each hold ends only when its own transaction ends. Committing a transaction makes its version and releases its hold, so `POST /api/v0/pieces/gc` afterwards answers 200 `{"removed": 0}` until that version is pruned; discarding it releases its hold, which ends at once if the upload's idle age has already passed, so the next sweep answers 200 `{"removed": 33}` for the 131072 bytes once no other hold and no version remains. A hold is therefore not the upload's alone: identity A uploads 131072 bytes and commits, then two transactions both stage a write naming that hash; the first commits, which makes a version and ends the upload's hold, and the second stays open, so pruning that first version and sweeping removes nothing while the second transaction is open. The second transaction's commit then finds every piece it named where it was, and once it commits and that version is pruned too, the sweep answers 200 `{"removed": 33}`; a second transaction discarded instead releases its hold the same way and the pieces go with the first's prune. A commit therefore never finds the pieces it named gone: they were held from the moment the write was staged, and a write staged after the last hold had ended and a sweep had removed them was refused before it could be staged. An upload no version ever names is released by the same idle age that ends an upload with no activity for it (`defra.blob.upload.abort`): after it, `GET /api/v0/blobs/<id>` answers 404 `{"error": "upload not found: <id>"}` and the next sweep answers 200 `{"removed": 33}` for its 32 pieces and its list. Whichever comes first ends the hold: a version naming the value, or the idle age passing with none. A committed upload of a value at or under the inline limit (`defra.blob.inline`) waits with the upload the same way: its bytes are kept with the upload under the same hold, a sweep removes nothing for them since they are no piece, and they go when the upload is aborted or its idle age passes, as `defra.blob.upload.abort` says of any upload; a write that names that hash writes them into its field's block. The hold is the node's that took the upload, so a sweep elsewhere removes nothing for an upload that node never took.

# `defra.piece.gc.interrupted`: A sweep stopped part way loses nothing

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

A sweep that stops before it ends removes the pieces it reached and keeps every piece a kept version names, and the next sweep removes the rest and removes nothing twice. A sweep the node runs on its own schedule is the one that can stop part way, since the operator's `POST /api/v0/pieces/gc` answers once with everything it removed or not at all: a node that stopped mid-sweep and started again removes what the first sweep left and nothing twice, and the counts its two runs record add up to 33 for one aborted upload of 131072 bytes, whose 32 pieces and list no kept version names. No request parameter cuts a sweep short, so no caller drives a half sweep, and this rule is checked by the store's own tests rather than by a testo scenario. Every document reads as it did before the first sweep throughout, since a sweep removes only what no kept version names.

# `defra.piece.gc.when`: When a sweep runs, and who may ask for one

- **Parents:** ["defra.piece.gc"]
- **Scenarios:** []

An operator runs a sweep with `POST /api/v0/pieces/gc`, which is checked against the node permission of a collection truncate before the node looks at anything: an identity without it is refused with `not authorized to perform operation. Permission: truncate-collection`, whether or not there is anything to remove. A request naming a transaction in `x-defradb-tx` fails with `piece sweep cannot run in a transaction`. The node also sweeps on its own schedule when its configuration turns that on, which it is not by default, and a value's pieces are as reachable to a read after such a sweep as after one an operator asked for. Where a removed piece sits in the value log, its space comes back only when that log reclaims it, so a sweep and the log's own cleanup are two steps of one reclamation (`defra.piece.value_log`).
