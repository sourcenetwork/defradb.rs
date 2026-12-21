# `defra.blob.pieces`: The piece sizes a Blob field cuts at

- **Parents:** ["defra.blob"]
- **Status:** "proposed"

How big a value's pieces are is a property of the field, not of the node, so two nodes cut the same stored bytes into the same pieces and report the same piece list (`defra.piece.same`). A Blob field declares its sizes with `@pieces`, and the collection's definition carries them beside the cutter that uses them. The list a value's cut produces records those same sizes and that same cutter (`defra.piece.list.spec`), so a node re-cuts a stored value at the sizes it was cut at even if it never sees the collection's definition. The sizes never reach a value's `{hash, size}` (`defra.blob.identity`), which is the same whatever they are.

# `defra.blob.pieces.declare`: `@pieces` records the cutter, its version and the sizes

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** ["blob::declare::pieces_records_the_cutter_its_version_and_the_sizes", "db::merge::blob_pieces::a_blob_field_records_the_pieces_its_sdl_states", "db::merge::blob_pieces::a_first_definition_carries_its_pieces_to_the_replica"]

Adding `type Recording { title: String audio: Blob @pieces(min: 32, avg: 64, max: 128) }` records, for `Recording.audio`, the cutter `fastcdc`, its version `1`, and the sizes `min: 32`, `avg: 64` and `max: 128`, in KiB. `GET /api/v0/collections?name=Recording` answers one version whose `Fields` entry named `audio` reads `{"Name": "audio", "Pieces": {"Cutter": "fastcdc", "Version": 1, "MinKiB": 32, "AvgKiB": 64, "MaxKiB": 128}}` beside its `Kind` and the rest of the entry, and no entry of that version carries a `Pieces` unless its field is a `Blob`. A collection declaring other sizes answers those instead, so the sizes the SDL states are what the record shows, and a peer that receives the definition cuts a value the same way.

# `defra.blob.pieces.default`: A Blob field with no `@pieces` names the default sizes

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** ["blob::defaults::a_bare_blob_field_names_the_default_sizes", "db::merge::blob_pieces::a_bare_blob_field_is_given_the_defaults"]

Adding `type Recording { title: String audio: Blob }` records the default sizes for `Recording.audio`: cutter `fastcdc`, version `1`, `min: 64`, `avg: 128`, `max: 512` KiB. The default is listed explicitly, so a listing never leaves the sizes to be guessed: `GET /api/v0/collections?name=Recording` answers `{"Name": "audio", "Pieces": {"Cutter": "fastcdc", "Version": 1, "MinKiB": 64, "AvgKiB": 128, "MaxKiB": 512}}` in the entry named `audio` of the version, and a field that writes them out as `@pieces(min: 64, avg: 128, max: 512)` answers exactly the same record, and the value's piece list records `fastcdc`, version `1`, `65536`/`131072`/`524288` bytes (`defra.piece.list.spec`). A `Blob` field cut at other sizes answers that version's own `MinKiB`, `AvgKiB` and `MaxKiB`, never these.

# `defra.blob.pieces.order`: Sizes that are not in order are refused

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** ["blob::order::sizes_that_are_not_in_order_are_refused"]

Adding `type Recording { title: String audio: Blob @pieces(min: 128, avg: 64, max: 512) }` fails with `@pieces sizes must be min <= avg <= max, got 128, 64, 512. Field: Recording.audio`. Nothing is stored: `type Recording { title: String audio: Blob }` can be added afterwards.

# `defra.blob.pieces.min`: A minimum piece below 4 KiB is refused

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** ["blob::min::a_minimum_piece_below_four_kib_is_refused"]

Adding `type Recording { title: String audio: Blob @pieces(min: 2, avg: 128, max: 512) }` fails with `@pieces min must be at least 4 KiB, got 2. Field: Recording.audio`. `@pieces(min: 4, avg: 4, max: 4)` is accepted.

# `defra.blob.pieces.max`: A maximum piece above 4096 KiB is refused

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** ["blob::max::a_maximum_piece_above_4096_kib_is_refused"]

Adding `type Recording { title: String audio: Blob @pieces(min: 64, avg: 128, max: 8192) }` fails with `@pieces max must be at most 4096 KiB, got 8192. Field: Recording.audio`. `@pieces(min: 64, avg: 128, max: 4096)` is accepted.

# `defra.blob.pieces.negative`: A size below zero is refused with the value it was given

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** ["blob::negative::a_negative_size_is_refused_with_the_value_it_was_given"]

Adding `type Recording { title: String audio: Blob @pieces(min: -1, avg: 128, max: 512) }` fails with `@pieces min must be a non-negative 32-bit integer, got -1. Field: Recording.audio`, so the refusal carries the number that was wrong. The same refusal names `avg` or `max` when that argument holds the negative number. Nothing is stored: `type Recording { title: String audio: Blob @pieces(min: 4, avg: 4, max: 4) }` can be added afterwards.

# `defra.blob.pieces.field`: `@pieces` is refused off a `Blob` field

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** ["blob::field::pieces_is_refused_off_a_blob_field"]

Adding `type Recording { title: String @pieces(min: 64, avg: 128, max: 512) audio: Blob }` fails with `@pieces is only allowed on a Blob field. Field: Recording.title`. The same refusal comes for a `JSON`, `Int` or relation field, and nothing is stored: `type Recording { title: String audio: Blob }` can be added afterwards.

# `defra.blob.pieces.immutable`: The sizes cannot change between collection versions

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** ["blob::immutable::the_sizes_cannot_change_between_versions", "blob::immutable::a_rename_cannot_carry_a_size_change", "blob::immutable::a_patch_may_replace_a_relation_field_with_a_blob_of_the_same_name", "blob::immutable::a_patch_may_replace_a_blob_with_a_new_blob_of_the_same_name", "db::collection::blob_pieces::a_patch_may_not_change_the_sizes", "db::collection::blob_pieces::a_rename_cannot_carry_a_size_change", "db::collection::blob_pieces::a_patch_may_replace_a_self_reference_with_a_blob_of_the_same_name", "db::collection::blob_pieces::a_patch_may_drop_a_blob_and_add_a_new_one_with_the_same_name", "db::merge::blob_pieces::a_synced_patch_that_changes_the_pieces_is_refused", "db::merge::blob_pieces::a_synced_patch_that_renames_and_resizes_is_refused", "db::merge::blob_pieces::a_synced_patch_that_keeps_the_pieces_is_merged", "db::merge::blob_pieces::a_synced_rename_that_keeps_the_pieces_is_merged", "schema::pieces_tests::a_rename_cannot_carry_a_size_change_through_a_patch", "schema::pieces_tests::a_new_blob_replacing_an_id_less_field_may_have_its_own_sizes"]

A value's pieces are cut at its field's sizes, and another version's sizes would cut the same bytes differently, so the sizes a version records stand for it. `PATCH /api/v0/collections` with `{"Patch": [{"op": "replace", "path": "/Recording/Fields/audio/Pieces", "value": {"Cutter": "fastcdc", "Version": 1, "MinKiB": 64, "AvgKiB": 128, "MaxKiB": 1024}}]}` fails with `piece settings cannot change between versions. Collection: Recording, Version: <version id>, Changed: the @pieces sizes`, and `GET /api/v0/collections?name=Recording` still answers `"MinKiB": 64`, `"AvgKiB": 128` and `"MaxKiB": 512` for that field. A field that keeps its ID and changes its name is still that field, so a rename cannot carry a change of sizes either. A field whose stored ID is empty — the shape the SDL gives a self-referencing relation — is matched by name only against fields that state no ID, so a patch that drops it and adds a `Blob` under that name with its own sizes is accepted as a new field: `PATCH /api/v0/collections` with `[{"op":"remove","path":"/Recording/Fields/2"},{"op":"add","path":"/Recording/Fields/2","value":{"Name":"friend","Kind":"Blob","Typ":"lww","Pieces":{"Cutter":"fastcdc","Version":1,"MinKiB":32,"AvgKiB":64,"MaxKiB":128}}}]` on `type Recording { title: String friend: Recording }` succeeds and the field lists `"MinKiB": 32`, `"AvgKiB": 64` and `"MaxKiB": 128`. A peer's patch that states other settings for a field already held is refused with the same text and the version is not stored, while one that restates the settings already held merges. A patch that renames the collection or drops the field is a change of the collection's definition, not of these settings, and follows the rules a collection version follows.

# `defra.blob.pieces.enforced`: A patch and a peer's definition follow the rules the SDL does

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** ["blob::immutable::a_patch_may_add_a_blob_with_valid_sizes", "blob::immutable::a_patch_may_not_add_a_blob_without_sizes", "blob::immutable::a_patch_may_not_add_a_blob_with_sizes_out_of_range", "blob::kind_change::a_patch_may_not_turn_a_string_field_into_a_blob_without_settings", "blob::kind_change::a_patch_may_not_turn_a_blob_with_settings_into_a_string", "db::collection::blob_pieces::a_patch_may_add_a_blob_with_pieces", "db::collection::blob_pieces::a_patch_cannot_add_a_blob_without_pieces", "db::collection::blob_pieces::a_patch_cannot_add_a_blob_with_bad_sizes", "db::merge::blob_pieces::a_synced_patch_adding_a_blob_without_pieces_is_refused", "db::merge::blob_pieces::a_synced_patch_adding_a_blob_with_bad_sizes_is_refused", "db::merge::blob_pieces::a_synced_patch_adding_a_blob_with_settings_is_merged", "db::merge::blob_pieces::a_first_definition_that_keeps_to_the_rules_is_taken", "db::merge::blob_pieces::a_synced_patch_changing_a_string_to_blob_without_pieces_is_refused", "db::merge::blob_pieces::a_synced_patch_changing_a_blob_to_string_keeps_no_pieces", "schema::pieces_tests::a_patch_may_not_change_a_string_field_to_a_blob_without_settings", "schema::pieces_tests::a_patch_may_not_change_a_blob_with_settings_to_a_string", "schema::pieces_tests::a_blob_stored_without_settings_does_not_block_a_patch_to_another_field", "schema::pieces_tests::a_replacement_blob_sharing_a_stored_blobs_name_is_new_and_needs_settings"]

Nothing parses the `Blob` field a patch adds or a peer sends, so the rules the SDL enforces are checked on those fields too. `PATCH /api/v0/collections` with `{"Patch": [{"op": "add", "path": "/Recording/Fields/-", "value": {"Name": "video", "Kind": "Blob", "Typ": "lww"}}]}` fails with `@pieces is required on a Blob field. Field: Recording.video`, and the field is not stored. The same patch carrying `{"Cutter": "fastcdc", "Version": 1, "MinKiB": 512, "AvgKiB": 128, "MaxKiB": 64}` fails with `@pieces sizes must be min <= avg <= max, got 512, 128, 64. Field: Recording.video`. The same patch carrying settings that follow the rules is accepted: the field is stored with those settings and documents then created can hold a `Blob` value in it and read it back. A definition a peer sends is refused with the same texts and nothing is stored, and one whose added `Blob` field follows the rules merges and keeps the settings it states. A field whose kind a patch changes is checked too: a `String` turned `Blob` with no settings is refused with `@pieces is required on a Blob field. Field: Document.data`, and a `Blob` carrying settings turned `String` is refused with `@pieces is only allowed on a Blob field. Field: Document.data`. A stored field a patch leaves alone keeps its settings, or none, untouched, because an older node can hold a `Blob` with no settings, which the SDL cannot produce: such a `Blob` does not hold up a patch to anything else (`schema::pieces_tests::a_blob_stored_without_settings_does_not_block_a_patch_to_another_field`), and no testo scenario reaches that case because no SDL declares it. A field whose ID the stored version does not hold is a new field, even when it carries the name of a stored one, so it is held to the rules and a `Blob` among them needs settings (`schema::pieces_tests::a_replacement_blob_sharing_a_stored_blobs_name_is_new_and_needs_settings`); a new `Blob` under a dropped one's name with sizes of its own is accepted, so a patch that drops `Recording.audio` and adds a new `audio` `Blob` with `@pieces(min: 32, avg: 64, max: 128)` stores the field at those sizes (`blob::immutable::a_patch_may_replace_a_blob_with_a_new_blob_of_the_same_name`). This is a deliberate divergence: Go writes no piece settings for a `Blob` field, so a definition a Go node sends for one is refused here with `@pieces is required on a Blob field`, and a `Blob` collection's definition hashes to an ID a Go node does not agree with.

# `defra.blob.pieces.cutter`: A cutter this build cannot run is refused

- **Parents:** ["defra.blob.pieces"]
- **Scenarios:** ["blob::cutter::a_patch_naming_a_cutter_this_build_cannot_run_is_refused", "db::merge::blob_pieces::a_first_definition_on_a_cutter_this_build_cannot_run_is_refused", "db::merge::blob_pieces::a_first_definition_on_a_version_this_build_cannot_run_is_refused", "db::merge::blob_pieces::a_first_definition_that_keeps_to_the_rules_is_taken"]

Only `fastcdc` version `1` cuts pieces here, so a definition naming another cutter or another version of it is refused rather than stored, since no value it describes could be cut or read back here. A peer's definition naming `no-such-cutter` version `1` fails with `@pieces cutter must be fastcdc version 1, got no-such-cutter version 1. Field: Document.data`, and one naming `fastcdc` version `99` fails with `@pieces cutter must be fastcdc version 1, got fastcdc version 99. Field: Document.data`; neither version is stored and no collection is made. A definition naming `fastcdc` version `1` with sizes in range is merged.
