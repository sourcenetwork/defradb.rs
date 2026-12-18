# `defra.blob.pieces`: The piece sizes a Blob field cuts at

- **Parents:** ["defra.blob"]
- **Status:** "proposed"

How big a value's pieces are is a property of the field, not of the node, so two nodes cut the same stored bytes into the same pieces and report the same piece list (`defra.piece.same`). A Blob field declares its sizes with `@pieces`, and the collection's definition carries them beside the cutter that uses them. The list a value's cut produces records those same sizes and that same cutter (`defra.piece.list.spec`), so a node re-cuts a stored value at the sizes it was cut at even if it never sees the collection's definition. The sizes never reach a value's `{hash, size}` (`defra.blob.identity`), which is the same whatever they are.

# `defra.blob.pieces.declare`: `@pieces` records the cutter, its version and the sizes

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** []

Adding `type Recording { title: String audio: Blob @pieces(min: 64, avg: 128, max: 512) }` records, for `Recording.audio`, the cutter `fastcdc`, its version `1`, and the sizes `min: 64`, `avg: 128` and `max: 512`, in KiB. `GET /api/v0/collections?name=Recording` answers one version whose `Fields` entry named `audio` reads `{"Name": "audio", "Pieces": {"Cutter": "fastcdc", "Version": 1, "MinKiB": 64, "AvgKiB": 128, "MaxKiB": 512}}` beside its `Kind` and the rest of the entry, and no entry of that version carries a `Pieces` unless its field is a `Blob`; a peer that receives the definition cuts a value the same way.

# `defra.blob.pieces.default`: A Blob field with no `@pieces` names the default sizes

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** []

Adding `type Recording { title: String audio: Blob }` records the default sizes for `Recording.audio`: cutter `fastcdc`, version `1`, `min: 64`, `avg: 128`, `max: 512` KiB. The default is listed explicitly, so a listing never leaves the sizes to be guessed: `GET /api/v0/collections?name=Recording` answers `{"Name": "audio", "Pieces": {"Cutter": "fastcdc", "Version": 1, "MinKiB": 64, "AvgKiB": 128, "MaxKiB": 512}}` in the entry named `audio` of the version, and a field that writes them out as `@pieces(min: 64, avg: 128, max: 512)` answers exactly the same record, and the value's piece list records `fastcdc`, version `1`, `65536`/`131072`/`524288` bytes (`defra.piece.list.spec`). A `Blob` field cut at other sizes answers that version's own `MinKiB`, `AvgKiB` and `MaxKiB`, never these.

# `defra.blob.pieces.order`: Sizes that are not in order are refused

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** []

Adding `type Recording { title: String audio: Blob @pieces(min: 128, avg: 64, max: 512) }` fails with `@pieces sizes must be min <= avg <= max, got 128, 64, 512. Field: Recording.audio`. Nothing is stored: `type Recording { title: String audio: Blob }` can be added afterwards.

# `defra.blob.pieces.min`: A minimum piece below 4 KiB is refused

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** []

Adding `type Recording { title: String audio: Blob @pieces(min: 2, avg: 128, max: 512) }` fails with `@pieces min must be at least 4 KiB, got 2. Field: Recording.audio`. `@pieces(min: 4, avg: 4, max: 4)` is accepted.

# `defra.blob.pieces.max`: A maximum piece above 4096 KiB is refused

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** []

Adding `type Recording { title: String audio: Blob @pieces(min: 64, avg: 128, max: 8192) }` fails with `@pieces max must be at most 4096 KiB, got 8192. Field: Recording.audio`. `@pieces(min: 64, avg: 128, max: 4096)` is accepted.

# `defra.blob.pieces.field`: `@pieces` is refused off a `Blob` field

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** []

Adding `type Recording { title: String @pieces(min: 64, avg: 128, max: 512) audio: Blob }` fails with `@pieces is only allowed on a Blob field. Field: Recording.title`. The same refusal comes for a `JSON`, `Int` or relation field, and nothing is stored: `type Recording { title: String audio: Blob }` can be added afterwards.

# `defra.blob.pieces.immutable`: The sizes cannot change between collection versions

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** []

A value's pieces are cut at its field's sizes, and another version's sizes would cut the same bytes differently, so the sizes a version records stand for it. `PATCH /api/v0/collections` with `{"Patch": [{"op": "replace", "path": "/Recording/Fields/audio/Pieces", "value": {"Cutter": "fastcdc", "Version": 1, "MinKiB": 64, "AvgKiB": 128, "MaxKiB": 1024}}]}` fails with `piece settings cannot change between versions. Collection: Recording, Version: <version id>, Changed: the @pieces sizes`, and `GET /api/v0/collections?name=Recording` still answers `"MinKiB": 64`, `"AvgKiB": 128` and `"MaxKiB": 512` for that field. A patch that adds a `Blob` field with its own `@pieces`, renames the collection, or drops the field is a change of the collection's definition, not of these settings, and follows the rules a collection version follows.
