# `defra.file.pieces`: The piece sizes a file field cuts at

- **Parents:** ["defra.file"]
- **Status:** "proposed"

How big a value's pieces are is a property of the field, not of the node, so two nodes cut the same bytes into the same pieces and report the same root. A file field declares its sizes with `@pieces`, and the collection's definition carries them beside the cutter that uses them.

# `defra.file.pieces.declare`: `@pieces` records the cutter, its version and the sizes

- **Parents:** ["defra.file.pieces"]
- **Scenarios:** []

Adding `type Recording { title: String audio: File @pieces(min: 64, avg: 128, max: 512) }` records, for `Recording.audio`, the cutter `fastcdc`, its version `1`, and the sizes `min: 64`, `avg: 128` and `max: 512`, in KiB. Listing the collection returns that record under the field's piece settings, and a peer that receives the definition cuts a value the same way.

# `defra.file.pieces.default`: A file field with no `@pieces` names the default sizes

- **Parents:** ["defra.file.pieces"]
- **Scenarios:** []

Adding `type Recording { title: String audio: File }` records the default sizes for `Recording.audio`: cutter `fastcdc`, version `1`, `min: 64`, `avg: 128`, `max: 512` KiB. The default is listed explicitly, so a listing never leaves the sizes to be guessed, and a field that writes them out as `@pieces(min: 64, avg: 128, max: 512)` lists exactly the same record.

# `defra.file.pieces.order`: Sizes that are not in order are refused

- **Parents:** ["defra.file.pieces"]
- **Scenarios:** []

Adding `type Recording { title: String audio: File @pieces(min: 128, avg: 64, max: 512) }` fails with `@pieces sizes must be min <= avg <= max, got 128, 64, 512. Field: Recording.audio`. Nothing is stored: `type Recording { title: String audio: File }` can be added afterwards.

# `defra.file.pieces.min`: A minimum piece below 4 KiB is refused

- **Parents:** ["defra.file.pieces"]
- **Scenarios:** []

Adding `type Recording { title: String audio: File @pieces(min: 2, avg: 128, max: 512) }` fails with `@pieces min must be at least 4 KiB, got 2. Field: Recording.audio`. `@pieces(min: 4, avg: 4, max: 4)` is accepted.

# `defra.file.pieces.max`: A maximum piece above 4096 KiB is refused

- **Parents:** ["defra.file.pieces"]
- **Scenarios:** []

Adding `type Recording { title: String audio: File @pieces(min: 64, avg: 128, max: 8192) }` fails with `@pieces max must be at most 4096 KiB, got 8192. Field: Recording.audio`. `@pieces(min: 64, avg: 128, max: 4096)` is accepted.

# `defra.file.pieces.field`: `@pieces` is refused off a `File` field

- **Parents:** ["defra.file.pieces"]
- **Scenarios:** []

Adding `type Recording { title: String @pieces(min: 64, avg: 128, max: 512) audio: File }` fails with `@pieces is only allowed on a File field. Field: Recording.title`. The same refusal comes for a `Blob`, `JSON`, `Int` or relation field, and nothing is stored: `type Recording { title: String audio: File }` can be added afterwards.

# `defra.file.pieces.immutable`: The sizes cannot change between collection versions

- **Parents:** ["defra.file.pieces"]
- **Scenarios:** []

A value's root names the pieces its field's sizes cut, so another version's sizes would cut the same bytes differently. Patching the collection to set `max` from `512` to `1024` fails with `piece settings cannot change between versions. Collection: Recording, Version: <version id>, Changed: the @pieces sizes`, and the collection still lists `64`, `128` and `512`. A patch that adds a `File` field with its own `@pieces`, renames the collection, or drops the field is a change of the collection's definition, not of these settings, and follows the rules a collection version follows.
