# `defra`: Behaviour the Rust version defines

Requirements that start in defradb.rs rather than in a Go integration test.

# `defra.storage`: Store sizing

- **Parents:** ["defra"]

How operators size the persistent store without selecting engine-specific names.

# `defra.storage.rewrite.recovery`: Recover an interrupted store rewrite on node startup

- **Parents:** ["defra.storage"]
- **Scenarios:** ["node::rewrite_recovery::a_missing_root_restores_the_original_store_before_cleanup", "node::rewrite_recovery::a_lone_rewrite_is_refused_and_preserved"]
- **Scope:** "On-disk node startup with a missing store directory."

If a rewrite stops after moving `P` to `P.legacy`, starting a node at `P` restores the original store before removing any `P.rewrite`. If only `P.rewrite` exists, startup fails with `found an unfinished rewrite` and `restore the store and open it again`, leaving the copy intact and `P` absent. With no store or rewrite files, a fresh nested data path still opens normally.

# `defra.storage.tuning`: Store tuning surface

- **Parents:** ["defra.storage"]
- **Scenarios:** ["node::storage_tuning::a_node_started_with_a_memory_budget_serves_requests", "node::storage_tuning::an_on_disk_node_with_the_embedded_profile_keeps_its_documents", "node::storage_tuning::store_tuning_config_keys_are_read_from_yaml"]

`defradb start` takes `--store-profile`, `--store-memory-budget`, `--store-block-cache-size` and `--store-write-buffer-size` (or `DEFRA_STORE_PROFILE`, `DEFRA_STORE_MEMORY_BUDGET`, `DEFRA_STORE_BLOCK_CACHE_SIZE` and `DEFRA_STORE_WRITE_BUFFER_SIZE`), over `datastore.store_profile`, `datastore.memory_budget`, `datastore.block_cache_size` and `datastore.write_buffer_size` in `config.yaml`; `NodeBuilder::with_store_profile` and `with_store_tuning` set the same for an embedder. A node started with them opens its store with them and serves requests. The profile is `server` by default and also accepts `embedded` and `wasm`; it sizes an on-disk store from regolith's preset of that name (`Options::default`, `Options::embedded`, `Options::wasm`), and nothing else: the key and value ceilings stay the server's, so the profile never changes which documents the node accepts. With no tuning set, the profile's values stay unchanged. A memory budget gives half to the block cache, which cached table index and filter blocks count against, and the other half to the memtables, which regolith bounds by `2 * M * (W + c) + M * W` for `M` write buffers of `W` bytes and arena chunks of at most `c` bytes (its `Options` docs). A budget pins `M` to 2, so each write buffer gets the memtable half less `4 * c`, divided by six, capped at 64 MiB, and the cache and that bound together never exceed the budget. The bound holds for entries no larger than an arena chunk: regolith gives a larger entry, up to the server's 64 MiB value ceiling, a chunk of its own, and applies an atomic batch to one memtable whole, so one large value or batch can take memory beyond the budget until its memtable is flushed. A budget does not lower the value ceiling, since sizing never changes which documents the node accepts. Explicit block-cache and write-buffer sizes are applied after the budget division. `defradb storage stats`, `defradb storage checkpoint` and `defradb server-dump` open the store with the configured profile, tuning and durability, as `start` does.

# `defra.storage.tuning.validation`: Store tuning validation

- **Parents:** ["defra.storage"]
- **Scenarios:** ["node::storage_tuning::a_store_sizing_the_store_cannot_hold_is_refused", "node::storage_tuning::a_start_flag_replaces_an_invalid_config_value", "node::storage_tuning::an_invalid_config_value_is_refused_when_the_store_opens", "node::storage_tuning::a_node_builder_refuses_tuning_over_explicit_regolith_options"]

A sizing the store cannot hold is refused before the store opens. It is checked when a command opens the store, after `defradb start` has applied its own flags, so a valid flag replaces an invalid value in `config.yaml`, and a command that opens no store is not refused for it. A budget below 16 MiB is refused with `invalid config: store memory budget <bytes> bytes is below the minimum of 16777216 bytes`. A zero write buffer is refused with `invalid config: store write buffer size must be greater than 0 bytes`. A budget whose block cache and memtable bound exceed it, as explicit sizes can make it, is refused with `invalid config: store memory budget <budget> bytes cannot hold a <cache>-byte block cache and the <bound> bytes of memtables 2 <write>-byte write buffers with <chunk>-byte arena chunks may take`. A budget whose arena chunks take the whole memtable half, which explicit regolith options with large arena chunks can make, is refused with `store memory budget <budget> bytes leaves no room for a write buffer beside 2 write buffers' <chunk>-byte arena chunks`. A profile other than `server` with `--store memory` is refused with `invalid config: store profile <profile> sizes an on-disk store; a memory store keeps the memory preset, so leave datastore.store_profile (--store-profile) at server`, and an unknown profile with `invalid config: invalid store profile '<name>': expected 'server', 'embedded', or 'wasm'`. A `NodeBuilder` given non-default tuning or a profile other than `server` together with explicit `with_regolith_options` fails to build with `store tuning and a store profile do not apply over explicit regolith options; size the regolith options themselves`, with a data path or without one.

# `defra.storage.compaction`: The store is compacted when the node is idle and as it closes

- **Parents:** ["defra.storage"]

The engine reclaims superseded data only when a level fills, so a node that has written and rewritten keeps dead bytes on disk. A compaction of the whole store frees them without changing any document, version or signed block. A node runs one when it has been quiet, and as it closes.

# `defra.storage.compaction.idle`: A node that stops writing compacts its store

- **Parents:** ["defra.storage.compaction"]
- **Scenarios:** ["node::store_compaction::an_idle_node_compacts_its_store_and_reads_the_same_data", "node::store_compaction::an_in_memory_node_is_never_compacted"]

After a node has committed no write for `datastore.compact_idle_secs` (default 60 seconds) and either has not compacted since it opened or has written, since its last compaction started, at least a quarter of the store's size in tables (every kind of write counts, the ones still in memory too), it compacts the store. A store that is already compact compacts in microseconds. The files on disk shrink, and every document, every version and every signed block reads exactly as it did before: the same `_docID`s, field values, `_commits` (cids, heights, heads, links and signatures) and signature checks. A node on an in-memory store, or one whose store has not been written enough since its last compaction, compacts nothing; a completed compaction's baseline is the writes at its start, so writes that land while it runs are not counted in it and another compaction is due after another idle period once a quarter of the store's table bytes has been written since it began, while an interrupted compaction leaves the store due.

# `defra.storage.compaction.writes`: A node that keeps writing is not compacted

- **Parents:** ["defra.storage.compaction"]
- **Scenarios:** ["node::store_compaction::a_node_that_keeps_writing_is_not_compacted", "node::store_compaction::only_a_committed_transaction_counts_as_a_write"]

A node that commits a write at least once per idle period never starts a compaction, however long it runs and however much it has written. A write that lands while a compaction runs stops it before its next slice; the slices already compacted stay compacted, and an interrupted compaction leaves the store due. A completed compaction's baseline is the writes at its start, so writes during it are not counted and another is due after another idle period once a quarter of the store's table bytes has been written since it began. Only one compaction of a store runs at a time.

# `defra.storage.compaction.close`: A clean close compacts the store until a soft deadline

- **Parents:** ["defra.storage.compaction"]
- **Scenarios:** ["node::store_compaction::a_clean_close_compacts_the_store_within_its_budget", "node::store_compaction::a_close_leaves_a_compact_store_alone", "node::store_compaction::a_close_whose_budget_runs_out_reports_an_interrupted_compaction", "node::store_compaction::a_node_shut_down_to_wipe_its_store_does_not_compact_it"]
- **Scope:** "the shutdown-during-idle, held-claim and concurrent-close clauses are covered by unit tests in `crates/database/db/src/database/close_tests.rs`, and the reopen clause by unit tests in `crates/engine/storage/src/backends/regolith/compaction/mod.rs`"

When a node is shut down cleanly, after its requests have drained and its workers have stopped, it compacts a store that has not compacted since it opened or that the engine has written a quarter of its size in tables to since the last compaction, until `datastore.compact_on_close_secs` seconds (default 10) have passed: it checks the soft deadline before starting each slice, so the planning pass and a slice already running when the deadline passes may overrun it and finish before the close continues. If another compaction, or a slice a dropped one left running, still holds the store's claim, the close waits for it within the budget and then compacts the store if it is still due. The slices it finishes stay compacted when the budget ends it, a shutdown that arrives while an idle compaction runs stops it before its next slice instead of waiting for the rest of the store, and the data reads the same after a restart. A node that sets the budget to 0 closes without compacting, and so does one whose store is already compacted, one that is closed a second time, and one that is shut down to purge its data. A close that comes while another close compacts waits for it, so the store is never closed under the compaction. A failed close can be retried by a later close. Once the store has closed, no compaction keeps its directory locked, so dropping the store lets it be opened again unless a store backup is still copying it.

# `defra.storage.compaction.config`: The compaction periods are configuration

- **Parents:** ["defra.storage.compaction"]
- **Scenarios:** ["node::store_compaction::the_compaction_flags_reach_the_node_options", "node::store_compaction::a_node_started_with_the_compaction_flags_keeps_its_documents_across_a_restart"]

`defradb start` takes `--compact-idle-secs` and `--compact-on-close-secs` (or `DEFRA_COMPACT_IDLE_SECS` and `DEFRA_COMPACT_ON_CLOSE_SECS`) over `datastore.compact_idle_secs` and `datastore.compact_on_close_secs` in `config.yaml`; the flags and their environment variables apply to `defradb start`, and commands that open the store themselves, like `backup import --local`, use the `config.yaml` values. `NodeBuilder::with_compact_idle_after` and `with_compact_on_close_budget` set the same for an embedder. Unset, they are 60 and 10 seconds. A value of 0 turns that trigger off. The compaction counts as `defradb.storage.events` with the event `store_compaction_started`, `store_compaction_completed` (its bytes are the table bytes it freed) and `store_compaction_interrupted`.

# `defra.index`: Secondary indexes

- **Parents:** ["defra"]

Index behaviour beyond what Go's integration suite checks.

# `defra.index.keyspace_isolation`: Secondary index keyspace isolation

- **Parents:** ["defra.index"]
- **Scenarios:** ["collection.truncate.isolation.truncate_preserves_other_collections"]

Secondary index entries occupy a keyspace disjoint from document and schema-version keys. Querying and dropping an index or truncating its collection leaves other collections' documents and definitions intact, including for collection short IDs whose legacy index prefixes overlapped other key families.

# `defra.index.unique_writer`: Unique-index errors name only the writer

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::unique_writer::a_unique_index_error_names_the_writer_and_its_value"]

With a unique index on `User.name` and a stored `{"name":"alice","age":1}`, adding `{"name":"alice","age":2}` fails with `can not index a doc's field(s) that violates unique index. DocID: <new document's DocID>, name: alice`. Updating another document's `name` to `alice` fails with `failed to update index: can not index a doc's field(s) that violates unique index. DocID: <updated document's DocID>, name: alice. IndexName: User_name_ASC`. The error never contains the DocID of the document already holding the value, which the writer may not be allowed to read. Go develop builds the same text (`NewErrCanNotIndexNonUniqueFields`, `NewErrUpdateIndex`).

# `defra.index.merged_field`: An index on a merged field follows the merged value

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::merged_field::text::a_text_index_follows_local_edits", "index::merged_field::text::a_text_index_follows_merged_edits", "index::merged_field::json::a_json_index_follows_merged_edits"]

For a field whose CRDT merges by value (text, JSON), the index holds only the current value. After a local edit, or after two nodes edit the field concurrently and replicate to each other, a filter on the merged value fetches one index entry and one document, and a filter on any earlier value fetches none.

# `defra.index.counter`: An index on a counter follows its total

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::merged_field::counter::a_counter_index_follows_local_increments", "index::merged_field::counter::a_counter_index_follows_merged_increments", "index::crdt::index_new_with_collection_level_index_on_pn_counter_should_succeed", "index::crdt::index_new_with_composite_index_including_pn_counter_should_succeed", "index::crdt::index_new_with_p_counter_field_should_succeed", "index::crdt::index_new_with_p_counter_field_via_directive_should_succeed", "index::crdt::index_new_with_pn_counter_field_should_succeed", "index::crdt::index_new_with_pn_counter_field_via_directive_should_succeed", "index::crdt::index_new_with_pn_counter_float_field_should_succeed", "index::crdt::index_new_with_unique_index_on_pn_counter_should_succeed"]

A counter field can be indexed. After local increments, or after two nodes increment concurrently and replicate to each other, an equality or range filter on the total fetches one index entry and one document, and a filter on any earlier total fetches none. An index on a counter can be created through the index API or `@index`, alone, in a composite, unique or collection-level index. Go rejects an index on a counter field.

# `defra.index.counter.restart`: Increments a counter index still owes survive a restart

- **Parents:** ["defra.index.counter"]
- **Scenarios:** ["index::merged_field::counter::a_counter_index_follows_increments_made_before_a_restart"]

An increment whose commit has returned is never lost by its counter index, even when the node stops before the index catches up. With `Note { count: Int @crdt(type: pcounter) @index }` on a node that keeps its data, a note created at 1 and incremented by 2 and then by 3, and the node restarted, `Note(filter: {count: {_eq: 6}})` returns the note, the same filter explained fetches one index entry and one document, and `Note(filter: {count: {_in: [1, 3]}})` fetches none. The index catches up by itself after the node starts, with no further write.

# `defra.index.offset_limit`: Ordered index paging reserves offset in its scan budget

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::index_offset_limit::ordered_index_offset_limit_returns_the_requested_page"]

An ordered query over an indexed field with `limit: 3, offset: 2` reads `limit + offset` index entries, returns exactly the page after skipping two, and leaves the query offset to the limit node so it is not applied twice. The same paging is correct when the ordered field is not indexed.

# `defra.index.json.matches-scan`: A JSON index answers a filter as a full scan does

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::json_index_matches_scan::ne_under_all_matches_a_full_scan", "index::json_index_matches_scan::nested_array_operators_match_a_full_scan", "index::json_index_matches_scan::bare_negatives_match_a_full_scan", "index::json_index_matches_scan::positive_all_and_any_match_a_full_scan", "index::json_index_matches_scan::array_operators_on_a_path_match_a_full_scan", "index::json_index_matches_scan::an_object_filter_under_all_fails_with_and_without_the_index", "index::json_index_matches_scan::the_index_serves_positive_all_and_not_negative_all", "index::json_index_matches_scan::a_composite_json_index_matches_a_full_scan", "index::json_index_matches_scan::a_descending_json_index_matches_a_full_scan", "index::json_index_matches_scan::a_unique_json_index_matches_a_full_scan", "index::json_index_matches_scan::updates_and_deletes_keep_the_index_matching_a_full_scan", "index::json_index_matches_scan::updates_and_deletes_keep_a_unique_json_index_matching_a_full_scan", "index::json_index_matches_scan::an_in_listing_an_object_matches_a_full_scan", "index::json_index_matches_scan::a_json_field_second_in_a_composite_index_matches_a_full_scan", "index::json_index_matches_scan::null_checks_at_a_path_match_a_full_scan", "index::json_index_matches_scan::the_index_serves_positive_filters_and_not_its_fallbacks", "index::json_index_matches_scan::all_with_a_page_matches_a_full_scan", "index::json_index_matches_scan::any_beside_all_on_one_path_matches_a_full_scan", "index::json_range_paths::ne_under_all_on_two_paths_finds_the_empty_array", "index::json_range_paths::like_under_all_on_two_paths_finds_the_empty_array", "index::json_index_matches_scan::backfilled_json_scalars_and_arrays_match_a_full_scan", "db::definition::format_json::opening_replaces_native_json_keys_even_among_leaf_keys", "db::definition::migration::reindex::task::tests::format_upgrade_leaves_a_failed_unique_json_index_to_settlement"]

Adding an ordered index after storing a top-level JSON number or array gives the same matches as indexing it at creation. Opening a store with index format 5, 6 or 7 rebuilds its ordered indexes on JSON fields before they answer queries, even if an earlier rebuild stopped partway. This removes obsolete entries even when both representations were present, so deleting a document leaves no match. Unrelated indexes need no format rebuild. A migration that already failed on a unique JSON value does not prevent the store from opening. Its collection continues to use scans until the owed rebuild succeeds. The format rebuild still writes transformed values back and remains required even if the original migration destination leaves the active history.

On `custom: JSON @index`, a filter served by the index returns what the same filter returns on an unindexed field, and when the index cannot answer a filter exactly the query reads every document instead, with `indexFetches` 0. The empty-array entries `defra.index.json.all-empty` describes are read only by `_all`: `{custom: {tags: {_all: {_eq: 1}}}}` returns the documents whose `tags` is `[]` along with those whose elements pass, and `{custom: {_all: {_eq: 1}}}` does the same for a top-level `[]`, both served by the index. `_any`, `_eq`, ranges, `_like` and `_eq: null` never return a document for its `[]`, and a range or `_like` over an array path stops below the empty-array entries, so `{custom: {tags: {_any: {_gt: 0}}}}` counts no `indexFetches` for a `[]`. An `_any` beside `_all` on the same array, `{custom: {tags: {_all: {_eq: 1}, _any: {_eq: 1}}}}`, does not read the empty-array entries either, since `_any` fails `[]`. `_ne`, `_nin` and `_nlike` return `[]` as a full scan would (`[] _ne 5` is true): at the top level they read every index entry, so `{custom: {_ne: 5}}` returns `[]`, `{"tags": []}` and `[[]]`, and at a path inside the value, as in `{custom: {tags: {_ne: 5}}}`, they read every document, because an array or object at the path has its entries deeper. The index serves `_all` and `_any` only with `_eq`, `_in`, a range, `_like` or `_ilike` at one array level, and `explain` shows its `indexFetches`; with `_ne`, `_nin`, `_nlike`, `_nilike`, or an array operator inside another (`_all` in `_all`, `_all` in `_any`, `_all` in `_none`), the query reads every document, because an element that is an object or an array has no entry. The query also reads every document in three more cases. A property under `_all` or `_any`, as in `{custom: {tags: {_all: {a: {_eq: 1}}}}}`, fails with `unknown operator in array condition: a` with or without the index. `_eq: null`, or an `_in` that lists null, at a path inside the value returns a document without that path, as `{"other": 1}` for `{custom: {title: {_eq: null}}}`, since a missing property reads as null and has no entry. An `_in` or `_nin` that lists an object or an array, as `{custom: {tags: {_all: {_in: [1, {x: 1}]}}}}`, returns `{"tags": [{"x": 1}]}`. A top-level `{custom: {_in: [null, 5]}}` is served by the index and returns a null `custom`. On a composite index the same rules hold for each JSON field whose `_eq` narrows the scan, not only the first: with `@index(includes: [{field: "age"}, {field: "custom"}])`, `{age: {_eq: 25}, custom: {tags: {_none: {_any: {_eq: 1}}}}}` reads every document and returns `{"tags": [[2]]}`, and `{age: {_eq: 25}, custom: {_eq: 3}}` returns `{"age": 25, "custom": 3}` from one index fetch. `_all` with `limit`, `offset` and `order`, on `name` or on `custom`, returns the same page as without the index. A descending, composite or unique JSON index answers `_all` and `_any` with `_eq`, `_in` and ranges as a full scan does, and a unique one keeps doing so across updates and deletes. With `_all` on two paths of one JSON index, `{custom: {a: {_all: {_ne: 25}}, b: {_all: {_ne: 25}}}}` still returns both `{"a": [1], "b": []}` and `{"a": [], "b": [1]}`, by a full scan; with `_like` in place of `_ne` the index serves the query and the same two documents return.

# `defra.index.json_range_paths`: Range conditions on two JSON paths each keep their path

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::json_range_paths::ranges_on_two_paths", "index::json_range_paths::all_ranges_on_two_paths", "index::json_range_paths::a_range_and_ne_on_two_paths", "index::json_range_paths::two_bounds_on_one_path_still_narrow", "index::json_range_paths::like_and_ne_on_two_paths", "index::json_range_paths::a_range_and_like_on_two_paths", "index::json_range_paths::like_and_a_range_on_two_paths", "index::json_range_paths::eq_and_like_on_two_paths", "index::json_range_paths::a_range_and_like_on_one_path", "index::json_range_paths::nin_and_like_with_a_missing_nin_path", "index::json_range_paths::ne_and_like_with_a_missing_ne_path", "index::json_range_paths::ranges_from_two_any_clauses_on_one_path", "index::json_range_paths::two_bounds_in_one_any_clause", "index::json_index_matches_scan::a_pattern_from_another_any_clause_matches_a_full_scan", "index::json_index_matches_scan::a_pattern_from_another_any_clause_on_a_typed_array_matches_a_full_scan"]

On `custom: JSON @index`, `{custom: {a: {_gt: 10}, b: {_lt: 20}}}` returns `{"a": 30, "b": 5}`, the same holds under `_all` for `{"a": [30], "b": [5]}`, and `{a: {_gt: 10}, b: {_ne: 25}}` returns it too. A bound is never applied at a path other than its own: when the range conditions name different paths, the index scan keeps one path and leaves the other to the filter. Two bounds on one path, `{a: {_gt: 10, _lt: 20}}`, still narrow the scan to that range. A `_like` pattern is never tested at another path either: `{a: {_like: "x%"}, b: {_ne: 25}}` returns `{"a": "xa", "b": 5}`, because the full scan reads the path of its first `_like`-family condition with that condition's pattern, and the filter checks the rest. A bare `_ne` or `_nin` at a path never gives the scan its path, since an array or object there has its entries deeper and passes it; with nothing else to narrow the scan, the query reads every document. When an `_eq`, `_in` or range on another path narrows the scan, the pattern is left to the filter: `{a: {_gt: 10}, b: {_like: "x%"}}` returns `{"a": 15, "b": "xa"}`, in either order, and so does `{a: {_eq: 15}, b: {_like: "x%"}}`. A pattern on the scanned path still filters the scan: `{a: {_gt: "xa", _like: "x%"}}` returns `{"a": "xb"}` and not `{"a": "yb"}`. A bare `_nin` passes a document without its path, so `{a: {_nin: [25]}, b: {_like: "x%"}}` returns `{"b": "xa"}`, as without the index. `_ne` does not pass a missing path, so `{a: {_ne: 25}, b: {_like: "x%"}}` returns `{"a": null, "b": "xa"}` but not `{"b": "xa"}`, as without the index. Bounds from two `_any` clauses on one path are never joined into one range, since each may match a different element: `{_and: [{custom: {a: {_any: {_gt: 10}}}}, {custom: {a: {_any: {_lt: 20}}}}]}` returns `{"a": [5, 30]}`. Two bounds inside one `_any`, `{a: {_any: {_gt: 10, _lt: 20}}}`, still bound one element, so `[5, 30]` does not match. For the same reason a `_like` pattern from another `_any` clause is never tested on the scanned element: `{_and: [{custom: {tags: {_any: {_eq: 5}}}}, {custom: {tags: {_any: {_like: "x%"}}}}]}` returns `{"tags": [5, "xa"]}`, and so does the same filter with `_lt: 100` in place of `_eq: 5`; on `tags: [String] @index`, `{_and: [{tags: {_any: {_eq: "a"}}}, {tags: {_any: {_like: "x%"}}}]}` returns `["a", "xa"]`.

# `defra.index.partial_lens_read`: A partial lens read is indexed but not stamped

- **Parents:** ["defra.index"]
- **Scenarios:** ["issues::t_3044::indexed_collection_query_after_two_lenses_returns_migrated_fields"]

When any transition from a stored version to the active version runs no transform, a read applies the registered transforms, indexes the migrated result, and does not stamp it as the active version. Registering another transform later still applies it, and a query over an indexed field after two migrations returns the migrated fields.

A transition without a lens may be given one later, so the same rule applies to an intended identity transition. Until the path is complete, reads may rerun the earlier lenses. Explicit identity materialization is a separate operation.

# `defra.index.descending_json_path`: Descending JSON paths filter with unambiguous sentinels

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::json_descending::descending_json_index_filters_an_array_path", "index::json_descending::descending_json_index_filters_a_nested_path_range"]

A JSON field indexed `DESC` serves `_any` over an array path and `_gt` over a nested scalar path. The path remains in its ordinary encoded order while only the scalar value is inverted, so an array path and a longer property path cannot collide and the path range sentinels bracket every value at that path.

# `defra.index.keyspace`: Collection short IDs cannot collide with another family

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::keyspace::a_tagged_index_keyspace_keeps_collections_separate"]

Collections whose short IDs are `100` and `118`, the bytes `d` and `v` that name the document and version key families, each answer a query filtered on their indexed field with only their own row. Since truncate removes one index at a time (`defra.collection.truncate.other_collections`), no client operation reads or deletes by a whole collection's index prefix, so this scenario also passes on the untagged layout. The fixed `/index/` tag that keeps index keys out of the other families is checked in storage, by `index_keyspace_is_tagged_across_the_byte_boundary` and `index_keyspace_scans_stay_per_collection_across_short_ids`.

# `defra.index.patch_indexed_field`: A patch refuses to remove an indexed field

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::remove_indexed_field::removing_an_indexed_field_names_the_index_and_keeps_the_collection_usable", "index::remove_indexed_field::removing_a_fulltext_field_names_the_field_and_keeps_the_collection_usable", "index::remove_indexed_field::removing_an_embedding_source_keeps_the_collection_usable"]

A collection patch that removes a field named by an index, full-text index, or vector embedding is refused, and nothing changes: the collection keeps the field and its index or embedding, and documents can still be written. The error names what still uses the field:

- a regular index: `index '<index name>' references field '<field>' which does not exist in schema`, e.g. `index 'Users_name_ASC' references field 'name' which does not exist in schema`;
- a full-text index: `full-text index on field '<field>' references a field which does not exist in schema`;
- a vector embedding's source field: `the given field does not exist. Embedding generation field: <field>`.

# `defra.index.backfill_under_writes`: An index created under writes finishes its backfill

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::backfill_under_writes::an_index_created_under_updates_is_built_and_used", "db::index::create::index_backfill_finishes_when_the_cache_lags_the_stored_definition"]

An index created while documents of its collection are updated is built: its backfill completes, the listing shows no failed backfill, and a filter on the indexed field fetches through the index, for a value an update wrote during the build as for an untouched one. The backfill identifies its index by ID in the definition it reads from the store, so a node whose collection cache is behind the committed index definition still completes it and never fails with `index '<name>' disappeared during backfill`.

# `defra.index.ddl_under_writes`: An index dropped or created under writes is used once built

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::ddl_under_writes::an_index_dropped_and_created_again_under_updates_is_built_and_used", "index::ddl_under_writes::indexes_created_one_after_another_under_updates_are_built", "index::ddl_under_writes::activating_a_version_publishes_its_indexes", "db::index::publication::an_index_created_while_a_commit_hook_holds_events_is_used", "db::index::publication::an_index_dropped_while_a_commit_hook_holds_events_can_be_created_again", "db::index::under_writes::an_index_recreated_while_updates_run_is_built", "db::index::under_writes::a_second_index_created_while_updates_run_is_built", "db::index::under_writes::two_indexes_created_together_are_built"]

An index created, or dropped and created again under the same name, while documents of its collection are updated behaves as it does with no writes running. A drop or a create returns only once the node's own view of the collection has the change, so a create right after a drop succeeds and is never refused with `cached schema differs from persisted version '<version>'`. When the backfill completes, the listing shows the index's execution as completed and a filter on the indexed field fetches through the index from then on, without a restart. A backfill that fails is covered by `defra.index.backfill_failed`.

Activating a collection version exposes that version's index definitions. A schema patch that adds a one-to-one relation index exposes the index as soon as the patch commits. A refresh racing a completed backfill keeps the completed index available. A backfill cannot settle an index belonging to a different collection that took the same name.

Reconciling an already built index returns its definition without consuming an index ID. New IDs are above existing and retired IDs. Exhausting the available IDs reports `the index ID sequence exceeded u32`.

# `defra.index.backfill_failed`: A failed backfill stops maintaining its index

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::failed_backfill::a_failed_unique_backfill_stops_maintaining_the_index"]

A unique index whose backfill fails because existing documents share a value stays in the listing with status `2` and the backfill's `can not index` reason. Writers stop maintaining it: another document with that same value is accepted without a restart, and queries scan the collection instead of fetching through the failed index.

# `defra.collection`: Collection-wide operations

- **Parents:** ["defra"]

Operations on a collection's documents as a whole.

# `defra.collection.truncate_ownership`: Truncate removes document mappings and block ownership

- **Parents:** ["defra.collection"]
- **Scenarios:** ["db::collection::truncate::truncate_removes_doc_id_mappings_and_block_ownership"]

Each block records the DocIDs that own it; field blocks are content-addressed and carry no document identity, so ownership is a set. Before `Truncate`, a document's genesis field block is owned by its DocID. After `Truncate`, the DocID no longer resolves on this node and the block has no owner.

# `defra.collection.truncate_under_writers`: Truncate finishes while clients update the collection

- **Parents:** ["defra.collection"]
- **Scenarios:** ["collection.truncate.under_writers.truncate_finishes_while_writers_update_the_collection", "collection.truncate.under_writers.truncate_finishes_while_writers_update_an_unindexed_field", "db::collection::truncate_under_writers::an_unfiltered_truncate_finishes_while_every_attempt_meets_a_writer", "db::collection::truncate_under_writers::a_failed_purge_leaves_marked_documents_and_a_rerun_finishes"]

An unfiltered truncate (`truncate_<Collection>`, `DELETE /api/v0/collections/<name>/truncate`, `defradb client collection truncate`) succeeds while other clients keep updating documents that exist when it starts, with or without an index on the updated field: the updates never make it fail with a transaction conflict. Once it has started on a document, an update of that document no longer commits: GraphQL `update_<Collection>` returns `[]` for it whether selected by filter or by `docID`. The collection API returns `document not found: <docID>` for an update of a marked document. If a purge fails after marking, a later truncate can finish removing the marked documents. When the truncate returns, a query of the collection with `showDeleted: true` returns `[]`.

The guarantee does not cover creates, deletes, peer merges, or updates that create chunks for a `@chunk` parent. Those can still make a purge run out of retries. If a truncate returns an error after it marked documents, those documents remain deleted but not purged: ordinary reads return nothing, `showDeleted: true` lists them, and running the same truncate again finishes removing them.

# `defra.save_many`: Save many documents in one transaction

- **Parents:** ["defra"]

`Node::save_docs` creates or updates a batch of documents of one collection in one transaction, through the same request path as a GraphQL mutation (NAC, document ACP, signing, encryption). It is a core API with no HTTP or CLI route.

# `defra.save_many.create_or_update`: Each document is added or updated

- **Parents:** ["defra.save_many"]
- **Scenarios:** ["mutation::save_many::save_many_updates_a_stored_document_and_adds_a_new_one"]

With `User { name: String, age: Int }` holding Alice (`age: 40`), saving `[{_docID: <alice>, age: 41}, {name: "Bob", age: 50}]` leaves Alice at `age: 41` with her name unchanged and adds Bob. The call returns the saved documents' DocIDs in the order given.

# `defra.save_many.migration`: Update the migrated document when saving by ID

- **Parents:** ["defra.save_many.create_or_update"]
- **Scenarios:** ["mutation::save_migrated::a_named_save_keeps_an_omitted_lens_value", "mutation::save_migrated::a_committed_named_save_keeps_an_omitted_lens_value", "mutation::save_migrated::a_supplied_false_wins_over_the_lens", "mutation::save_migrated::a_committed_false_wins_over_the_lens", "mutation::save_migrated::discarding_a_named_save_keeps_the_original_document"]

If a migration gives John `verified: true`, saving only his ID and a new name keeps `verified: true`. Supplying `verified: false` overrides the migration. The returned ID and the ID read after commit are unchanged. Discarding the transaction leaves John and his migrated value intact.

# `defra.save_many.atomic`: One document that fails saves none

- **Parents:** ["defra.save_many"]
- **Scenarios:** ["mutation::save_many::one_document_that_fails_saves_none"]

When one document of the batch cannot be saved, the call fails with that document's error and no document of the batch is stored, including the ones before it: saving `[{name: "Bob"}, {name: "Carol", nickname: "C"}]` on a `User` with no `nickname` field fails, and neither Bob nor Carol exists afterwards.

# `defra.save_many.deleted`: A deleted document is not saved again

- **Parents:** ["defra.save_many"]
- **Scenarios:** ["mutation::save_many::a_deleted_document_is_not_saved_again"]

A document whose DocID names a document that was deleted fails the batch with `a document with the given ID has been deleted`, and nothing of the batch is stored. A DocID naming a stored document the caller cannot see fails with `document not found or not authorized to access`, so a save never bypasses document ACP.

# `defra.save_many.transaction`: In a caller's transaction, the batch lands on commit

- **Parents:** ["defra.save_many"]
- **Scenarios:** ["mutation::save_many::a_batch_in_a_transaction_lands_on_commit", "mutation::save_many::a_discarded_batch_stores_nothing", "mutation::save_many::an_empty_batch_stores_nothing"]

Saved in a caller's transaction, the documents are not visible outside it until it commits, and are never stored if it is discarded. An empty batch succeeds and stores nothing.

# `defra.purge`: Hard delete of documents by DocID

- **Parents:** ["defra"]

`DB::purge_by_doc_ids_as` (and `DbTransactionRegistry::purge_by_doc_ids_as`, in a caller's transaction) removes documents from this node only: no CRDT operation is written and nothing is replicated. It is checked against the node permission of a collection truncate. A filtered truncate removes each chunk of matching documents through the same purge.

# `defra.purge.removes_document`: A purged document leaves nothing to find

- **Parents:** ["defra.purge"]
- **Scenarios:** ["mutation::purge::purge_removes_the_document", "mutation::purge::purge_removes_the_unique_index_entry"]

After purging alice from a `User { name: String, age: Int }` collection, a full scan of `User` returns no row for alice and no trace of a document that cannot be resolved. With a unique index on `name`, the purged document's index entries are gone too: adding a new document with `name: "alice"` afterwards succeeds instead of failing with `can not index a doc's field(s) that violates unique index`.

# `defra.purge.fulltext`: Delete and purge remove a document from full-text search once

- **Parents:** ["defra.purge"]
- **Scenarios:** ["mutation::purge::purging_a_deleted_document_preserves_the_survivors_score", "db::collection::purge::purge_removes_fulltext_postings_and_statistics_once", "db::collection::purge::purge_after_interrupted_truncate_removes_only_outstanding_entries", "db::collection::purge::peer_writes_after_interrupted_truncate_do_not_lose_the_indexed_value"]

With `harvest` and `orchard` in an `@fulltext` field, deleting `orchard` leaves one indexed document, an average field length of one word and no posting for `orchard`. Purging the deleted document succeeds, counts one and removes it even from `showDeleted: true`, without changing those statistics or the remaining document's positive `BM25` score for `harvest`. Purging `orchard` while it is still live gives the same result. Repeating either purge succeeds with count zero and changes nothing. Purging from a missing collection fails with `collection '<name>' not found`.

If full truncate stops after hiding the documents but before removing their values, purging a marked document by ID still removes its outstanding postings and corpus contribution. A document deleted before the truncate is not subtracted again. Retrying the truncate does not change which contributions remain to be removed. If a peer's edit or delete arrives first, it removes the old contribution without making the hidden document searchable again. A later purge leaves the remaining documents' scores unchanged.

These rules hold when the interruption preceded an upgrade, including for a nonempty field made entirely of stop words. Its document counts toward corpus size even though it has no posting. An interrupted truncate of a `@dagless` collection also leaves cleanup due for the retained rows.

# `defra.purge.mappings`: Purge removes every DocID alias of the document

- **Parents:** ["defra.purge"]
- **Scenarios:** ["mutation::purge::purged_doc_id_no_longer_resolves", "db::collection::purge::purge_drops_the_doc_id_mappings_and_owner_edges"]

Once a document is purged its DocID no longer resolves on this node, and neither does any other DocID that pointed at the same document (an older alias). Looking any of them up returns not-found. No block's ownership record names a purged DocID any more, including the blocks a purge keeps.

# `defra.purge.history`: A purge deletes the document's history, unless the collection is branchable

- **Parents:** ["defra.purge"]
- **Scenarios:** ["db::collection::purge::purge_deletes_history_and_keeps_a_block_another_document_owns", "db::collection::purge::purging_every_owner_together_deletes_the_shared_block", "db::collection::purge::a_block_a_merge_adopts_during_the_purge_is_kept", "mutation::purge::a_purged_document_can_be_added_again", "db::collection::purge::purge_keeps_a_branchable_collections_history", "db::collection::purge::purge_drops_the_related_document_history", "db::collection::purge::truncate_drops_the_related_document_history"]

A purge always deletes every block reachable from the document's heads that no other document owns: for a document created as `{"name":"Alice","age":40}` and updated once, both composite blocks, both first-version field blocks and the updated field block (five blocks) are gone. A field block is content-addressed, so two documents with the same `name` share one `name` block. Purging one of them keeps the shared block; purging the other later removes it. Purging both in one call removes it as well, whether the shared block is a current head or is reached only through an older version. A block another document comes to own while the purge runs (a merge that finds the block already stored) is kept. In a `@branchable` collection the history stays: the collection DAG links every version's composite (one collection block per document commit), so the purge keeps every block of the document's history, in the caller's transaction as in its own, and the collection's `_commits` and its sync stay whole; only the purged owner edges go. There is no option to keep or prune history.

# `defra.purge.no_conflict`: A purge does not fail on a concurrent block store or owner write

- **Parents:** ["defra.purge"]
- **Scenarios:** ["db::collection::purge::a_sync_storing_a_walked_block_again_does_not_fail_the_purge", "db::collection::purge::a_truncate_chunk_reruns_after_a_conflicting_owner_write"]

A purge commits successfully even when another transaction stores one of the blocks the purge is walking (as a P2P sync recreating a block would) and commits first: the attempt runs again. A truncate chunk, filtered or not, does the same when a merge adopts a block it decided to delete.

# `defra.purge.count`: Purged documents are counted once they commit

- **Parents:** ["defra.purge"]
- **Scenarios:** ["db::collection::purge::the_count_names_each_stored_document_once", "mutation::purge::purge_counts_each_stored_document_once", "mutation::purge::a_discarded_purge_removes_nothing", "mutation::purge::a_purge_in_a_transaction_lands_on_commit", "mutation::purge::a_purge_in_a_transaction_is_invisible_until_commit", "db::collection::purge::a_purge_in_a_transaction_conflicts_with_a_definition_change"]

A DocID that names no document is not an error and is not counted: purging `[alice, bob, alice]` succeeds and counts 2. A purge run in a caller's transaction removes nothing until that transaction commits, and nothing at all if it is discarded; it validates the collection's definition as every write there does, so a definition change committed first makes the transaction's commit conflict.

# `defra.store_purge`: Purge wipes the whole store and restarts the node

- **Parents:** ["defra"]

`POST /api/v0/purge` (and `client purge --force`) deletes everything the node keeps in its store and starts the node again with the same options, as Go's `PurgeAndRestart` does. The request is answered `200` at once; the node then stops, its store is wiped, and it starts again. In Rust the process that embeds the node does the restart, so the node only asks for it through a purge handler (`NodeBuilder::with_purge_handler`, or `Node::purge_as` in process); `defradb start` is one such process. The route and `Node::purge_as` check in one order: the `DocumentUpdate` node permission when node access control is on, then development mode (`defra.store_purge.dev_mode`), then, for the route only, collection management (without it the route answers `503` with `Collection management operations are not enabled.`, as before), then a purge handler (`defra.store_purge.no_handler`). One purge runs per start of the node: a second request while the first is under way is answered `200` and starts nothing more. Purge by DocID (`defra.purge`) is a different operation with its own requirements.

# `defra.store_purge.wipes`: After a purge nothing of the old store is left

- **Parents:** ["defra.store_purge"]
- **Scenarios:** ["node::purge::purge_removes_every_collection_and_document"]

Take a node with a `Users` collection under a document ACP policy, a document identity 1 created and a `reader` relationship that lets identity 2 read it. After a purge the node lists no collection (`GetCollections` answers `[]`). Adding the policy, the collection and the same document again gives a fresh store's state: identity 2 reads no `Users` document, because its relationship went with the old store. Documents, heads, blocks, indexes, DocID mappings and ACP policies and relationships are all removed, because the purge drops every key of the store rather than deleting collections one by one.

# `defra.store_purge.persists`: A purged persistent store stays empty after a restart

- **Parents:** ["defra.store_purge"]
- **Scenarios:** ["node::purge::a_purged_persistent_node_stays_empty_after_a_restart"]

A node with its data on disk that is purged, then stopped and started again over the same directory, still lists no collection. The wipe is on disk, not only in the restarted node's memory.

# `defra.store_purge.restart`: `defradb start` serves again on the same address after a purge

- **Parents:** ["defra.store_purge"]
- **Scenarios:** ["node::purge::purge_restarts_defradb_start_on_the_same_address"]

`defradb start --url 127.0.0.1:0`, once purged, stops answering and then answers again at the URL it served before the purge: the port the first start was given is kept, never a new one picked from `:0`. The restarted node lists no collection. If the node's teardown fails during a purge (the embedded Vera node does not stop, or the database does not close), `defradb start` exits with that error and wipes nothing, instead of restarting over a store it could not close.

# `defra.store_purge.keyring_kept`: A purge keeps what the keyring holds

- **Parents:** ["defra.store_purge"]
- **Scenarios:** ["node::purge::purge_keeps_a_keyring_held_identity_and_peer_key", "node::purge::defradb_start_refuses_a_keyring_climbing_into_the_vera_state"]

A `defradb start` node with its keyring on, a node identity in it and P2P on has the same node identity DID and the same peer ID after a purge: the keyring lives outside the store, and the purge never removes it.

The purge compares paths as the filesystem resolves them: `.` and `..` resolved and symbolic links followed. A keyring or data directory configured to climb back into a directory the purge removes, such as `--keyring-path x/../vera/keys` with the embedded Vera node's `<rootdir>/vera`, is refused: `defradb start` does not start, and fails with `refusing to wipe '<rootdir>/vera': it holds '<rootdir>/x/../vera/keys', which a purge keeps`. Disjoint paths written with `.` or `..` start as before. A keyring path that passes through a symbolic link sitting in a directory the purge removes, such as `<rootdir>/vera/keys` linking to a keyring elsewhere, is refused the same way, because the removal would take the link and the configured path with it.

Only a keyring the node keeps on disk is protected this way: the file backend, or systemd-creds, whether configured or reached as the Linux system backend's fallback without a D-Bus session. A system keyring (secret-service over D-Bus, the macOS Keychain) or `--no-keyring` leaves the keyring path unused, so that path alone never stops `defradb start`.

An Orbis remote signer (`--signer-type orbis`) is held for the whole of `defradb start`, so after a purge the restarted node signs with the same Orbis signer as before it.

# `defra.store_purge.store_peer_key_regenerated`: A peer key held in the store is regenerated

- **Parents:** ["defra.store_purge"]
- **Scenarios:** ["node::purge::purge_regenerates_a_store_held_peer_key"]

A node with P2P on whose peer key lives in its store (`--no-keyring`, or an embedded node built without `NodeBuilder::with_peer_keyring`) loses that key with the rest of the store: after the purge it has a new peer ID, as Go does without a keyring.

# `defra.store_purge.no_handler`: A node with no purge handler refuses the purge

- **Parents:** ["defra.store_purge"]
- **Scenarios:** ["node::purge::purge_without_a_handler_is_refused"]

An embedded node serving HTTP with collection management and development mode on, but built without `NodeBuilder::with_purge_handler`, answers `POST /api/v0/purge` with `501` and `purge needs the embedding application to wipe the store and restart the node: register a purge handler (NodeBuilder::with_purge_handler)`, and changes nothing: its collections and documents are all still there. `Node::purge_as` fails with the same text. This diverges from Go, whose node always runs under its CLI and answers `200`; before this change such a Rust node answered `200` and deleted its collections one by one.

# `defra.store_purge.dev_mode`: A purge needs development mode

- **Parents:** ["defra.store_purge"]
- **Scenarios:** ["node::purge::purge_is_refused_without_development_mode", "node::purge::defradb_start_refuses_the_purge_without_development_mode"]

Without development mode `POST /api/v0/purge` answers `403` with `operation not permitted whilst development mode is disabled. Operation: Purge`, Go's text, and the node keeps all its data. This holds however the purge is asked for, as Go checks it in `PurgeAndRestart` itself: `defradb start` without `--development`, and an embedded node built without `NodeBuilder::with_development`, whether through the route, the CLI client or `Node::purge_as` in process. The route asks the node whether it is in development mode rather than reading its own HTTP config: an embedded node built with `NodeBuilder::with_development(true)` accepts the purge through the route as `Node::purge_as` does.

# `defra.store_purge.embedded_vera`: A purge resets the embedded Vera node's state

- **Parents:** ["defra.store_purge"]
- **Scenarios:** ["node::purge::purge_removes_the_embedded_vera_state"]

`defradb start --document-acp-type verars-embedded` keeps the embedded Vera node's chain under `<rootdir>/vera` and its submission journal under `<rootdir>/vera-worker`, under `--store memory` as under `--store regolith`. A purge removes both once the Vera node has stopped, so the restarted node starts a fresh chain and lists no collection. The keyring under the root directory is never removed.

# `defra.orphan_gc`: Reclaiming fetched blocks that never merged

- **Parents:** ["defra"]

Blocks fetched during P2P sync whose merge never happened (an abandoned fetch, a refused or discarded merge) are reclaimed by a periodic sweep. A purge never reaches them, since it walks out from documents. `DB::reclaim_orphan_blocks` takes a cutoff time, a resume key and a scan limit, and reports `next_key`, `scanned`, `reclaimed`, `repaired`, `conflicts` and `unparsed`.

# `defra.orphan_gc.reclaim`: Only unowned blocks fetched before the cutoff are reclaimed

- **Parents:** ["defra.orphan_gc"]
- **Scenarios:** ["db::block::orphan_gc::only_unowned_blocks_fetched_before_the_cutoff_are_reclaimed"]

With one block fetched an hour before the cutoff, one fetched an hour after it, one fetched with no recorded time, and one merged block, a sweep deletes only the first (block and its waiting state), scans 3 (merged blocks are not scanned), reports 1 reclaimed, 0 repaired, 0 conflicts and no next key. A block past the cutoff that a document owns is kept and is marked merged instead (1 repaired). Three unowned and one owned expired block in one sweep give 3 reclaimed, 1 repaired, 4 scanned.

# `defra.orphan_gc.race`: A merge committing during the sweep keeps its block

- **Parents:** ["defra.orphan_gc"]
- **Scenarios:** ["db::block::orphan_gc::a_merge_committing_after_the_nomination_keeps_its_block"]

A block nominated by the sweep whose merge commits before the sweep deletes it is kept, and is not counted as reclaimed.

# `defra.orphan_gc.import`: A running import keeps what it stored

- **Parents:** ["defra.orphan_gc"]
- **Scenarios:** ["backup::car_import::a_refused_imports_blocks_are_reclaimed_by_the_orphan_sweep", "db::block::orphan_gc::a_mark_written_before_imports_tagged_theirs_reads_as_a_fetch", "db::database::backup_import::the_orphan_sweep_leaves_what_a_running_import_stored", "db::database::backup_import::the_orphan_sweep_leaves_a_block_a_peer_fetched_that_a_running_import_needs", "db::database::backup_import::the_orphan_sweep_reclaims_what_a_refused_import_left", "db::block::orphan_gc::tests::a_decision_an_import_began_under_does_not_commit"]
- **Scope:** "the refused import's leftovers are covered by testo on a persistent node with the sweep on; the sweep running beside a halted upload and a peer's deferred merge are db-crate integration tests, which drive the import turn and peer merge in process where testo cannot hold an upload mid-flight."

A block backup import stores a document's blocks unmerged until the head that applies them merges, and a large file takes longer than the sweep's TTL. While an import runs on the node, the sweep leaves every block an import stored and has not merged, however old its mark, so the import finishes with every document whole; a block of the backup the node held unmerged before, a peer's fetch, is the import's once the import stores its batch, and a peer's merge that leaves a block unmerged does not take it from a running import. A sweep that began before an import and decides after the import began decides again. Once no import runs, a block a refused, failed or interrupted import stored and never merged is reclaimed like any other orphan block, and the import's own mark on it goes with it; a node that restarts counts no import running. An import's mark is the to-merge mark with the import's tag after its time; a mark a node wrote before imports tagged theirs (eight bytes of time) reads as a fetch's with its time, and the single `0xff` byte older builds wrote still holds none.

# `defra.orphan_gc.resume`: The sweep resumes, and stops when cancelled

- **Parents:** ["defra.orphan_gc"]
- **Scenarios:** ["db::block::orphan_gc::the_sweep_resumes_across_calls_and_stops_when_cancelled"]

With five expired blocks and a scan limit of 2, repeated sweeps, each starting from the previous next key, take more than one call, scan each block exactly once (5 in total), reclaim all 5, and end with no next key. A sweep that is already cancelled returns `context canceled`, scans nothing and deletes nothing.

# `defra.orphan_gc.refetch`: Re-receiving a block changes nothing

- **Parents:** ["defra.orphan_gc"]
- **Scenarios:** ["db::block::orphan_gc::storing_a_block_again_leaves_its_mark_and_a_merged_one_stays_merged", "db::block::orphan_gc::a_merge_racing_a_refetch_always_leaves_the_block_merged"]

A to-merge mark holds the time its block was first fetched. Storing again a block the node already holds writes nothing, as on main: a waiting block keeps its age and a merged one stays merged. A merge and a re-receive of the same block racing each other always leave it merged. A batch put holding one waiting and one merged block leaves both as they were. Go Shinzo renews the age of a waiting block on every re-receive; defradb.rs does not, so a re-put never writes a key the merge also writes and cannot add a conflict.

# `defra.orphan_gc.signature_owner`: A skipped field's signature block is still owned

- **Parents:** ["defra.orphan_gc"]
- **Scenarios:** ["db::merge::signature_blocks::a_merged_document_owns_its_signature_blocks_and_they_read_as_merged"]

With block signing on, a document `{"name":"John","age":30}` created on a node whose `User` has `age`, merged on a node whose `User` has only `name` (a rolling-upgrade schema skew), merges without error; on the receiver the signature block of the skipped `age` field block is owned by the document's DocID and reads as merged, so the orphan sweep never deletes it.

# `defra.orphan_gc.signature_merged`: Merging a signed block marks its signature block merged

- **Parents:** ["defra.orphan_gc"]
- **Scenarios:** ["db::merge::signature_blocks::a_merged_document_owns_its_signature_blocks_and_they_read_as_merged"]

A signature block received over P2P starts out marked to-merge. Merging a block whose `signature` link points at it clears that mark in the same transaction, so the orphan sweep never reclaims the signature of a merged block.

# `defra.orphan_gc.config`: When the sweep runs

- **Parents:** ["defra.orphan_gc"]
- **Scenarios:** ["db::block::orphan_gc::the_sweep_is_off_by_default_and_runs_every_five_minutes_for_half_hour_marks", "db::block::orphan_gc::with_the_sweep_on_an_abandoned_fetch_goes_once_its_mark_ages"]

The node configuration's `PincConfig::orphan_sweep` sets whether the sweep runs (off by default), the interval between sweeps (5 minutes by default) and how long a to-merge block is kept (30 minutes by default). The node runs it only on a persistent store; an in-memory store never sweeps. The first sweep waits one TTL; each sweep examines at most 100,000 marks and resumes where the previous one stopped. With the sweep on, a block put through the P2P blockstore and never merged is deleted once its mark ages past the TTL.

# `defra.retention`: Keeping only the recent history of each document

- **Parents:** ["defra"]

A collection can declare how much of each document's commit history it keeps with `@retention(maxDepth: N)`. Nothing happens on write: the operator applies it with a history prune of the collection (`DB::prune_history_as`, `POST /api/v0/collections/{name}/history/prune`, `defradb client collection --collection-name <name> prune-history`), which runs on this node only and replicates nothing. The depth is this node's own: it is not part of the collection's identity, so nodes that keep different depths share one collection, and the definition a peer receives over P2P does not carry it; a peer that should prune declares `@retention` in the collection it adds. Go has no history retention.

# `defra.retention.directive`: Declaring a retention depth

- **Parents:** ["defra.retention"]
- **Scenarios:** ["collection::retention::retention_needs_a_positive_max_depth", "collection::retention::a_branchable_collection_refuses_retention"]

`type User @retention(maxDepth: 2) { name: String age: Int }` records `"RetentionMaxDepth": 2` in the collection definition; a collection without the directive has no such field. A `maxDepth` that is missing, not an integer, zero or negative fails with `@retention directive requires a positive integer 'maxDepth' argument`. A `@branchable` collection keeps its whole history, since its collection DAG links every commit, so `@retention` on one fails with `invalid retention configuration: a branchable collection keeps its whole history. Collection: User`.

# `defra.retention.prune`: A history prune keeps the top N heights of each document

- **Parents:** ["defra.retention"]
- **Scenarios:** ["collection::retention::prune_keeps_the_top_heights_and_the_value", "collection::retention::a_pruned_document_takes_updates_and_prunes_again", "collection::retention::a_collection_without_retention_keeps_its_history", "collection::retention::a_field_head_kept_by_a_prune_goes_once_superseded", "collection::retention::a_deleted_document_is_pruned_the_same_way", "collection::retention::a_block_another_document_owns_is_kept", "collection::retention::a_version_read_past_a_prune_fails", "collection::retention::access::a_prune_inside_a_transaction_is_refused", "collection::retention::access::a_prune_needs_the_truncate_permission", "collection::retention::access::a_pruned_version_read_checks_the_app_read_first", "collection::retention::p2p::a_concurrent_head_below_the_window_is_kept", "collection::retention::p2p::pruned_history_a_peer_sends_back_goes_in_the_next_prune", "collection::retention::p2p::a_replicated_deletion_without_a_document_row_is_pruned"]

With `maxDepth: 2`, a document created as `{"name":"John","age":21}` and updated three times (`age` 22, 23, 24) has composite commits at heights 1 to 4. A prune removes the composites at heights 1 and 2 and reports `{"count": 2}`: `_commits` then returns composite and `age` commits at heights 4 and 3 only (a walk from the heads stops where the history was cut, with no error), while the `name` commit at height 1 stays because it is still that field's head, and the document still reads `{"name":"John","age":24}`. Once a later write replaces that `name` value, the next prune removes the old `name` commit too: every field commit that no kept composite links and that is no field's head goes. A composite that is a live head is never pruned, even below the window (a concurrent branch a peer merged), and a block another document owns is kept (it stays in the `_commits` of both documents). Running the prune again removes nothing and counts 0; after another update it removes the one composite that fell below the window. A collection without `@retention` keeps its whole history and counts 0. Deleted documents are pruned the same way.

A version read (`User(cid: "...")`) rebuilds a document from its whole history, so once that history is pruned it fails with `document <docID> cannot be read at a commit: its history was pruned to the collection's @retention depth (commit <cid> is gone); read it without a cid` instead of returning the fields the kept commits hold. The error names the document, so it reaches only a caller who may read the document: a caller that document ACP or the node's application read check refuses gets an empty result (`{"User": []}`), as it does from a version that is not pruned.

A prune is checked against the node permission of a collection truncate before the collection is looked up, so an identity without it is denied (`not authorized to perform operation`) whether or not the collection exists; an unknown collection then fails with `collection '<name>' not found`. Each document is pruned in a transaction of its own, so a prune sent inside an explicit transaction (in process, or with the transaction header over HTTP or the CLI's `--tx`) fails with `history prune cannot run in a transaction`.

Peers: a pruned commit cannot be fetched from this node any more. A pruned commit a peer sends again, or fetches back as the parent of a commit built on it, is recognised as already applied: it never becomes a head again, and it is stored with no owner until the next prune removes it again (or the orphan sweep, when on, after its TTL). A peer whose copy of a document is older than the window cannot catch up from this node alone: the history it is missing is gone here, so its fetch stays incomplete and is retried (a pushed head stays a pending DAG, retried at most every 60 seconds) until a peer that still holds that history serves it. Catching a peer up past a pruned window is left to #559.

# `defra.retention.checkpoint`: Certified document compaction

- **Parents:** ["defra.retention"]
- **Scenarios:** ["an_update_carries_a_lens_change_to_another_proof_field", "collection::proof_history::an_unchanged_update_commits_the_lens_value", "collection::proof_history::a_proof_history_collection_writes_blake2s_commits", "collection::proof_history::a_proof_history_collection_refuses_automatic_retention", "collection::proof_history::a_proof_history_document_takes_partial_updates_after_a_schema_patch"]

Checkpoint certification, recovery, and pruning require a configured embedder and have no client action. Database and peer integration tests exercise those paths directly.

Installing a live checkpoint for the first time records an arrival. Advancing a live document records an update with the new cut CID. Tombstones and replayed cuts add neither row. Unique-index conflicts from installation are published only after commit.

When a transport reports success only after blocks are durable, the receiver probes a remaining gap without waiting for blocks to land. Other transports retain the landing grace period.

A checkpoint-enabled document fetch preserves the ordinary rooted request: an available history within the CAR response cap needs one request, even on a deep chain. A whole rooted reply that lands the root and leaves a gap permits one exact probe from that provider, whether or not the receiver named haves. It does not repeat the rooted request before that probe. Merely holding the root or naming haves never permits an exact probe. The landed-root evidence is consumed by the probe, is scoped to its provider, and is cleared for each fetch attempt. Private transport regressions `checkpoint_probe_tests::a_fresh_receiver_probes_the_gap_without_reasking_the_root`, `checkpoint_probe_tests::an_ordinary_deep_history_with_a_verifier_keeps_one_rooted_request`, `checkpoint_probe_tests::a_held_root_deep_history_with_a_verifier_never_probes_at_depth_zero`, and `checkpoint_probe_tests::a_held_root_completed_reply_never_authorizes_a_probe` pin these budgets; client Testo cannot supply a checkpoint verifier or scripted transport completions.

An embedder with the local database handle and a configured `CheckpointVerifier` can use `CheckpointStore` to compact a document. `inspect_compaction_slice` exports the causal slice through a composite cut under block and byte limits. It stops at the supplied prior checkpoints. A `CompactionAuthority` can certify the cut, the prior boundaries, the ancestry commitment, and the state summary. The Vera adapter checks finality in the configured deployment and requires the configured checkpoint publisher. An embedder can pair it with a state proof verifier using `HybridCheckpointVerifier`. Both verifiers receive the same cut, prior boundaries, ancestry commitment, and state summary. The state proof verifier must bind its public statement to those inputs.

Recording evidence leaves history intact. Activation requires the cut to belong to the document and be an ancestor of every live composite head. Pruning checks this again in the transaction that deletes blocks. A new active cut must include the previous active cut as a boundary. Pruning runs in a transaction and protects live branches, collection history, pending merges, and shared blocks with their needed ancestry. For branchable collections with public LWW documents, a collection commit can retain a link to a compacted composite. Pruning requires every advertised collection head to lead to the certified cut so a fresh replica can restore the document and follow that link. Collection commits remain addressable. Time travel at the active LWW cut or a descendant replays from the certified state. Reads before the cut return `HistoryCompacted` when the caller can read the affected document.

A peer that may read both the missing block and the cut can receive a CAR checkpoint notice. The notice carries evidence and an inclusion witness for the exact missing CID. A peer with a configured verifier stages correlated notices without modifying the document. A bounded staging queue discards the oldest unused notice at capacity. Installing a cut retains the witness for the exact missing block separately so the node can serve it to other peers. When a document fetch reaches a pruned ancestor, the PINC adapter can restore an LWW document with empty local history. Protected recovery requires a live document registration and current read access for the receiving node from the configured ACP provider. Recovery writes document state and leaves ownership and grants with that provider. The receiver checks that the verified cut is reachable from the requested head, fetches only the certified heads, and resumes the walk from the installed cut. For an empty local history, an embedder can look up the staged cut and call `CheckpointStore::recover_staged_lww` with an authorized exact-block fetcher. Recovery verifies the document and collection version, then fetches and stages the missing LWW heads under the caller's block and byte limits. It installs the snapshot and records the cut in one transaction. A retry reuses verified blocks. Later notices can register witnesses for the installed cut and its certified prior cuts without replacing the active snapshot. A replica can install a successor that names its active cut as a prior boundary when its stored document and live heads still match the active checkpoint. It updates indexes and the checkpoint in the same transaction. A replica with local edits keeps its state until it can reconcile them.

New collections can opt into proof-compatible history with `type Entry @proofHistory { body: String }`. A collection cannot combine `@proofHistory` with `@dagless` because proof verification needs document history. The collection definition commits to the profile. A schema patch cannot switch an existing collection's profile. Document blocks use BLAKE2s-256, and values with equal LWW priority are ordered by binary CID. The profile supports public LWW collections and unsigned, unencrypted writes. An update of a document stored at an older schema version moves it to the current one: fields it does not write keep their stored winner, and a field a migration changed gets a new winner in the update's block. Proof verification remains a capability supplied by the embedder.

Embedded and PINC recovery check registration and read access before requesting certified heads. A refusal requests none. Installation checks access again so a revocation during fetch prevents installation. The embedded `recover_staged_lww` helper commits newly fetched heads with the authorized restore. A denied or aborted embedded restore leaves previously stored blocks intact and adds none.

A structural rewrite without a new field winner preserves the stored proof part, including its value, priority and winner digest. A missing part stays absent for a null value; a non-null value without a part or winner fails with `proof field is missing its winner CID`. A lens that changes a proof register remains applied on read rather than stamping the old value as migrated. A write with a new winner updates that field and preserves the other winners.

A collection tombstone watermark binds a collection ID, an increasing epoch, and exact deletion heads to a finalized authority checkpoint. Installing it fences listed document IDs that the replica has never seen. Only unfiltered collection replicators can fetch full watermark evidence in controlled access mode. For public regular collections without dependent chunk history, `evict_finalized_tombstones` retires rows and their owned history when the local head is the certified deletion or is covered by its certified ancestry. Policy-protected collections refuse eviction. The transaction keeps a compact replay fence for each retired ID and alias. A stale merge cannot recreate the retired document.

# `defra.replication_filter`: An embedder's filter on replicated documents

- **Parents:** ["defra"]

An embedder may give a node a `db::replication_filter::ReplicationFilter` (`DbOptions::with_replication_filter`, `NodeBuilder::with_replication_filter`), asked `allow_replication(collection_id, collection_name, doc_id, fields)` for every replicated document; refusing discards it. `collection_name` is the collection's name, the key a Go filter matches on, and `collection_id` is the ID, which stays the same across a rename. A node without one keeps every document, as before.

# `defra.replication_filter.field_values`: The fields the filter is given

- **Parents:** ["defra.replication_filter"]
- **Scenarios:** ["db::merge::replication_filter::the_filter_is_given_the_values_the_commit_writes", "db::merge::replication_filter::an_encrypted_or_undecodable_value_is_left_out"]

`fields` maps each field written in the head commit to its CBOR-decoded value, read from the head block itself and from the field blocks it links. A non-negative integer decodes as an unsigned 64-bit integer: a head linking `blockNumber` = 25951718 and `address` = `"0xabc"` gives `{blockNumber: 25951718 (uint64), address: "0xabc"}`. A field whose block is encrypted, whose value does not decode, or that has not arrived is left out rather than failing the document, so a filter keeps a document whose deciding field is missing.

# `defra.replication_filter.refusal`: A refused document stores nothing

- **Parents:** ["defra.replication_filter"]
- **Scenarios:** ["db::merge::replication_filter::a_refused_document_is_not_stored", "db::merge::replication_filter::a_refusal_in_a_batch_refuses_only_that_document"]

The merge asks the filter once the commit's blocks are local and before anything of the document is stored. A refusal is the head's terminal skip `refused by the replication filter`: nothing of the document is stored and the head is not merged again. In a batch only the refused event is skipped.

# `defra.replication_filter.branchable`: A branchable collection is not filtered

- **Parents:** ["defra.replication_filter"]
- **Scenarios:** ["db::merge::replication_filter::a_branchable_collection_is_not_filtered"]

A branchable collection's head commits many documents at once, so its documents are not filtered one by one: they merge whatever the filter says.

# `defra.request`: Request validation

- **Parents:** ["defra"]

How a GraphQL request is validated before it runs.

# `defra.request.cyclic_fragments`: Cyclic fragment spreads fail validation

- **Parents:** ["defra.request"]
- **Scenarios:** ["query::cyclic_fragments::fragments_spreading_each_other_fail_validation", "query::cyclic_fragments::a_cycle_no_field_spreads_still_fails_validation", "query::cyclic_fragments::a_fragment_spreading_itself_fails_validation"]

A request whose fragments spread each other in a cycle fails validation with no `data`, instead of recursing, whether or not a field spreads into the cycle, in a query or a subscription: `query { User { ...A } } fragment A on User { name ...B } fragment B on User { name ...A }` and the same fragments under `query { User { name } }` both return `Cannot spread fragment "A" within itself via B.`; `query { User { ...A } } fragment A on User { name ...A }` returns `Cannot spread fragment "A" within itself.` These are graphql-js's and Go's texts; defradb.rs said `circular fragment reference` before, and only when a field spread into the cycle.

# `defra.request.optional_variables`: An unset optional variable drops the field it fills

- **Parents:** ["defra.request"]
- **Scenarios:** ["query::optional_variables::an_empty_field_condition_filters_on_nothing"]

A nullable variable with no default that the request leaves out is not an error and is not `null`: the argument or input field it fills is left out, as Go does. `query ($plot: String, $minRating: Float64) { Book(filter: {plot: {_like: $plot}, rating: {_geq: $minRating}}) { title } }` with only `{"minRating": 4.2}` returns the books rated 4.2 or more, whatever their plot. An explicit `null` is kept, and a missing list item becomes `null`. defradb.rs failed with `Variable "$plot" was not provided` before (#2104).

# `defra.request.mutation_relation_filter`: A filtered update or delete follows relations

- **Parents:** ["defra.request"]
- **Scenarios:** ["mutation::delete_relation_filter::a_delete_filtered_through_a_relation_deletes_what_the_query_finds", "mutation::delete_relation_filter::an_update_filtered_through_a_relation_updates_what_the_query_finds"]

`delete_Person(filter: {authoredBooks: {genre: {_eq: "Dystopia"}}})` deletes and returns exactly the people `Person(filter: {authoredBooks: {genre: {_eq: "Dystopia"}}})` returns, and `update_Person` with the same filter updates them; people the filter does not reach are untouched. defradb.rs matched such filters against the stored document only, where a relation has no value, so it found nothing (#2099).

# `defra.request.mutation_doc_id_filter`: An update or a delete by document ID keeps its filter

- **Parents:** ["defra.request"]
- **Scenarios:** ["mutation::doc_id_with_filter::an_update_of_named_documents_keeps_the_condition_on_a_relation", "mutation::doc_id_with_filter::an_update_of_named_documents_keeps_the_condition_on_an_unmatched_relation", "mutation::doc_id_with_filter::an_update_of_named_documents_keeps_the_condition_on_a_field", "mutation::doc_id_with_filter::an_update_of_named_documents_keeps_the_condition_on_a_field_and_a_relation", "mutation::doc_id_with_filter::an_update_of_named_documents_keeps_the_condition_on_an_alternative_of_both", "mutation::doc_id_with_filter::a_delete_of_named_documents_keeps_the_condition_on_a_relation", "mutation::doc_id_with_filter::a_delete_of_named_documents_keeps_the_condition_on_an_unmatched_relation", "mutation::doc_id_with_filter::a_delete_of_named_documents_keeps_the_condition_on_a_field", "mutation::doc_id_with_filter::a_delete_of_named_documents_keeps_the_condition_on_a_field_and_a_relation", "mutation::doc_id_with_filter::a_delete_of_named_documents_keeps_the_condition_on_an_alternative_of_both"]

`update_Book` and `delete_Book` with both `docID` and `filter` write and return exactly the named books the filter matches, as `Book` with the same two arguments returns them, whether the filter is on the book's own fields, through a relation or both. A named book the filter does not match is left as it is, and that is no error. defradb.rs updated every named book when the filter went through a relation, and deleted every named book whatever the filter was.

# `defra.commits.link_delta`: Commit links and heads show their block's delta

- **Parents:** ["defra.commits"]
- **Scenarios:** ["query::commits::with_link_delta::a_composite_link_shows_its_field_delta"]

In `_commits { links { fieldName delta } heads { delta } }`, each link and head shows the base64 `delta` and `collectionVersionId` of the block it points to, as Go does: after an update that sets `genre: "Dystopia"`, the composite commit's `genre` link shows `aER5c3RvcGlh`, and a composite head shows `null`, since composites carry no field delta. An Immutable block shows the delta of the field the link names. defradb.rs showed `null` for every link before (#2625).

# `defra.request.schema_descriptions`: The GraphQL schema describes itself like Go's

- **Parents:** ["defra.request"]
- **Scenarios:** ["query::schema_descriptions::introspection_shows_go_descriptions"]

Introspection describes, in Go DefraDB's words (the only reference so far), every type, field, argument, input field and enum value both schemas share: collection objects (`_docID`, `_deleted`, `_version`, `GROUP` and the aggregates), filter, selector and operator blocks, `Commit`, `Signature`, the `_commits` query, mutations, `Ordering` and the custom scalars. A GraphQL client such as GraphiQL shows them in its docs pane. Exceptions: the built-in `ID`, `Int`, `Float` and `String` scalars keep async-graphql's texts, `docID` on update and delete is one ID in defradb.rs and is described as one, and `BlobOperatorBlock` says Blob where Go says String (#2106).

# `defra.request.relation_field_args`: Introspection shows the arguments of relation fields

- **Parents:** ["defra.request"]
- **Scenarios:** ["query::relation_field_args::relation_fields_show_their_arguments"]

A relation field shows in introspection the arguments the executor accepts on it, with Go DefraDB's names, types and descriptions: a one-to-one or many-to-one field such as `Book.author` takes `filter: AuthorFilterArg`, and a one-to-many field such as `Author.published` takes `docID: [ID!]`, `filter: BookFilterArg`, `groupBy: [BookField!]`, `limit: Int`, `offset: Int` and `order: [BookOrderArg]` (#2649).

# `defra.request.mutation_introspection`: Introspection shows the mutations the parser accepts

- **Parents:** ["defra.request"]
- **Scenarios:** ["query::mutation_introspection::mutations_show_go_arguments_and_types"]

For a collection `Book`, the `Mutation` type shows Go DefraDB's surface with its descriptions: `add_Book(encrypt: Boolean, encryptFields: [BookExplicitField!], input: [BookMutationInputArg!]): [Book]`, `update_Book(docID: [ID!], filter: BookFilterArg, input: BookMutationInputArg): [Book]`, `upsert_Book(add: BookMutationInputArg!, filter: BookFilterArg!, update: BookMutationInputArg!): [Book]` and `delete_Book(docID: [ID!], filter: BookFilterArg): [Book]`, where `BookExplicitField` lists the fields the schema declares. `update` and `delete` also take `docIDs: [ID]`, defradb.rs's own spelling of `docID`. `truncate_Book` takes no `docID`, since the parser does not accept one (#2649).

# `defra.request.subscription_introspection`: Introspection describes the subscriptions

- **Parents:** ["defra.request"]
- **Scenarios:** ["query::subscription_introspection::subscriptions_appear_in_introspection"]

Introspection names `Subscription` as the schema's `subscriptionType`, as Go DefraDB does. Like Go's, it has a field per collection (`Book: [Book]`) with the arguments of a query select (`cid`, `docID`, `filter`, `groupBy`, `limit`, `offset`, `order`, `showDeleted`), and `_commits: [Commit]` with the arguments of the `_commits` query. Subscriptions themselves run over Server-Sent Events (#2649).

# `defra.request.aggregate_introspection`: Introspection shows the aggregate arguments the executor accepts

- **Parents:** ["defra.request"]
- **Scenarios:** ["query::aggregate_introspection::aggregates_show_relation_and_root_arguments"]

As in Go DefraDB, a one-to-many relation field such as `Author.published` is an argument of `COUNT` (typed `Book__CountSelector`) and of `SUM`, `AVG`, `MIN` and `MAX` (typed `Book__NumericSelector`), and the `Query` root has `MIN` and `MAX` of nullable `Float` beside `COUNT`, `SUM` and `AVG`, with one argument per collection. Go's `ScalarAggregateNumericBlock` argument on a plain numeric field is not shown, since the executor does not aggregate a single scalar (#2649).

# `defra.index.range_filter`: A two-sided range filter fetches only the range

- **Parents:** ["defra.index"]
- **Scenarios:** ["index::range_filter::a_closed_range_returns_matching_rows", "index::range_filter::an_open_descending_range_returns_matching_rows", "index::range_filter::an_empty_range_returns_no_rows", "index::range_filter::a_closed_range_limits_index_fetches", "index::range_filter::an_open_descending_range_limits_index_fetches", "index::range_filter::an_empty_range_limits_index_fetches"]

Over the index suite's ten users (ages 20, 23, 28, 30, 32, 33, 42, 44, 48, 55), `User(filter: {age: {_geq: 28, _leq: 33}}) { name }` on `age: Int @index` returns Fred, John, Islam, Andy with `indexFetches: 4`; `filter: {age: {_gt: 28, _lt: 44}}` on `age: Int @index(direction: DESC)` returns Addo, Andy, Islam, John with `indexFetches: 4`; and the empty range `{_gt: 44, _lt: 30}` returns `[]` with `indexFetches: 0`. Both bounds limit the index scan, not just the lower one.

# `defra.index.range_filter.float32`: Float32 ranges agree with a full scan

- **Parents:** ["defra.index.range_filter"]
- **Scenarios:** ["index::float32_range::rounded_endpoints_match_the_unindexed_filter"]

A `Float32` score of 1 matches `_gt: 0.99999999` and `_lt: 1.00000001`, but neither strict comparison against 1. The stored binary value of `0.1` is `0.10000000149011612`, so it matches `_gt: 0.1` but not `_gt: 0.10000000149011612`. The same document IDs match without an index, with a score index, or with a descending score after an equality prefix. Go narrows the threshold itself; Rust keeps the precision of the filter.

# `defra.txn`: Transactions

- **Parents:** ["defra"]

Transaction behaviour beyond what Go's integration suite checks.

# `defra.txn.after_close`: A closed database refuses new transactions

- **Parents:** ["defra.txn"]
- **Scenarios:** ["db::database::close_tests::a_closed_database_refuses_read_and_write_transactions"]

Once `DB::close` succeeds, `DB::new_txn` returns `Error::DatabaseClosed` for
both read-only and read-write transactions on that database.

# `defra.http.write-outcome`: A refused write says whether it ran

- **Parents:** ["defra.txn"]
- **Scenarios:** ["txn::write_outcome::a_refused_graphql_write_carries_aborted"]

A GraphQL write error carries `extensions.outcome`, and a REST write error body carries `outcome`, whenever the server knows the result. It is `aborted` for a refusal the server knows did not commit, such as invalid input, denial, a unique-index refusal, a transaction conflict, or a closed database; it is `indeterminate` when a storage failure may have followed the commit. An error whose commit state the server cannot classify carries no outcome, and no HTTP write path classifies an overload refusal because admission queues the request instead. Go sends no `outcome` and its clients discard the extra field, so this is a Rust-only addition. A client may resend an unchanged write only when the answer says `aborted`, or when its connection was never established; a retryable status alone is not enough. GraphQL reads are POSTs but are still retried on a retryable status, while the decision to resend a GraphQL write comes from its mutation operation.

# `defra.txn.retained_view_abort`: A retained view does not suppress abort cleanup

- **Parents:** ["defra.txn"]
- **Scenarios:** ["shared_views::retained_view_refusal_awaits_direct_abort_callbacks"]
- **Scope:** "Native test in crates/engine/datastore/tests/shared_views.rs: Testo cannot hold a namespace view across a direct datastore commit or observe its callback completion."

When a view still holds a transaction, commit awaits its direct abort callbacks exactly once and returns `Cannot commit: transaction still has references`. No commit callback runs and the staged value is absent after the view drops. Releasing the view first allows the write and only the commit callbacks.
# `defra.txn.http_commit_bound`: A live server bounds its answer on a commit

- **Parents:** ["defra.txn"]
- **Scenarios:** ["http::commit_bound::a_commit_past_its_bound_answers_unknown_and_keeps_running", "http::commit_bound::the_bound_is_only_for_transaction_commits", "http::commit_bound::a_begin_is_not_bounded_as_a_commit", "txn::http_commit_bound::an_http_commit_past_its_bound_answers_unknown_and_lands"]

The HTTP server bounds only how long it waits to answer an explicit transaction commit. Past that bound, it answers `503` with JSON naming the bound and `outcome: "indeterminate"` ([`defra.txn.commit_outcome.indeterminate`](#defratxncommit_outcomeindeterminate-a-commit-the-node-cannot-vouch-for-says-indeterminate)). It does not cancel the commit: the worker-local commit keeps its ticket and lands or fails on its own, so the caller must not treat this as an abort. A transaction begin is not bounded this way, and a bound of `0` disables it.

The bound is `commit_timeout_ms`, in milliseconds, on the HTTP server, and it is opt in: `0`, the default, disables it.

The CLI's `client tx commit` sends a commit once and never retries it, so it reports the bound's answer, `commit outcome unknown after <bound> milliseconds`, rather than a later attempt's "not found", and exits with status 4.

# `defra.txn.crash_recovery`: A node killed during a commit recovers whole transactions

- **Parents:** ["defra.txn"]

A node whose process is killed with SIGKILL during or right after a commit, then started again on the same data directory, recovers every transaction whole.

# `defra.txn.crash_recovery.all_or_nothing`: A commit cut by a crash leaves all its writes or none

- **Parents:** ["defra.txn.crash_recovery"]
- **Scenarios:** ["txn::crash::a_commit_killed_before_its_log_write_leaves_nothing", "txn::crash::a_commit_killed_mid_log_write_leaves_nothing", "txn::crash::a_commit_killed_after_its_log_sync_keeps_everything"]

An explicit transaction that creates two documents in a collection with an index, whose node's process is killed with SIGKILL during its commit, has after the restart either both documents, through the collection and through the index, or neither. If the commit has not become durable when the process is killed, it leaves neither, and the restarted node takes a new write and keeps it across a second kill. If the commit has become durable but its answer has not been sent when the process is killed, it leaves both. This covers process termination with the operating system's page cache retained; it does not claim power-loss durability beyond the configured durability mode.

# `defra.txn.crash_recovery.committed`: A commit answered success survives a crash

- **Parents:** ["defra.txn.crash_recovery"]
- **Scenarios:** ["txn::crash::a_commit_answered_success_survives_a_kill"]

An explicit transaction whose commit answered success has all its writes after its node is killed with SIGKILL straight after the answer and started again on the same directory. A Go node keeps them too.

# `defra.txn.no_neighbour_conflict`: Updating one document does not conflict with its neighbour

- **Parents:** ["defra.txn"]
- **Scenarios:** ["txn::neighbour::updating_alice_survives_a_rewrite_of_bob", "txn::neighbour::updating_bob_survives_a_rewrite_of_alice"]

A transaction that reads document alice and updates her `age` to 10 commits successfully even though another writer rewrote every field of bob (the next document in the collection) and committed in between.

# `defra.txn.returned_field_not_decided`: A field an update returns does not conflict

- **Parents:** ["defra.txn"]
- **Scenarios:** ["txn::returned_field::an_update_commits_beside_a_write_of_a_field_it_returned"]

A transaction runs `update_Snap(input: {status: "claimed"}) { content }` and gets `content: "init"`; another writer sets `content` to `"changed"` and commits first. The transaction still commits, and the document reads `status: "claimed"`, `content: "changed"`. What an update returns is read, not decided on, so it is not validated at commit. Go conflicts here.

# `defra.txn.relation_join_read`: A query's one-to-one join does not fail its transaction's commit

- **Parents:** ["defra.txn"]
- **Scenarios:** ["txn::relation_join_read::a_one_to_one_join_read_does_not_fail_the_commit", "txn::relation_join_read::a_writer_of_the_same_link_still_loses_the_commit", "mutation::add::field_kinds::one_to_one_to_one::with_txn::transactional_creation_and_linking_of_relational_documents_backward"]

With `Book { name: String publisher: Publisher @primary }` and `Publisher { name: String published: Book }` and publishers Website and Online, an explicit transaction adds `{name: "Mine", _publisherID: <Website>}` and runs `Book { name publisher { name } }`, which returns only its own book. An autocommit `add_Book` of `{name: "Theirs", _publisherID: <Online>}` then succeeds, and committing the transaction succeeds too: the join's read of the books decides nothing, so it is not checked at commit. `Book { name publisher { name } }` then returns both books. If the autocommit book links Website instead, committing the transaction fails with `transaction conflict. Please retry` and only the autocommit book is stored: the transaction's own check that Website was free is still validated. The same holds for two explicit transactions that each add a book for a different publisher and then query books: both commit. Go fails the second of those commits with `transaction conflict. Please retry`; that is a deliberate divergence.

# `defra.txn.commit_outcome`: Every failed commit says whether it committed

- **Parents:** ["defra.http.write-outcome"]

A commit that fails tells its caller which of two things happened: nothing was committed, or the node cannot know whether it was. That is a typed decision made where the storage engine answers, `defra_core::CommitOutcome` (`Committed`, `NotCommitted`, `Indeterminate`), carried through the database, query and registry layers. The query layer converts it once into the wire's `query::txn::WriteOutcome`: `NotCommitted` is `aborted`, `Indeterminate` is `indeterminate`, and a commit that landed carries no outcome because only a failure reports one. The wire that then carries it is [`defra.http.write-outcome`](#defrahttpwrite-outcome-a-refused-write-says-whether-it-ran): `extensions.outcome` on a GraphQL write error, `outcome` on a REST write error body, and `outcome` on a commit failure's body from `POST /api/v0/tx/{id}`. The CLI's exit status and the in-process `commit_outcome()` read the same class. Go has no outcome field, so a Go node is not checked for it. `GET /api/v0/tx/{id}` keeps `unknown` for an ID it will not answer for (a foreign caller, an ID that names nothing, an expired record, an earlier start).

# `defra.txn.commit_outcome.committed`: An acknowledged commit stays

- **Parents:** ["defra.txn.commit_outcome"]
- **Scenarios:** ["txn::commit_outcome::an_acknowledged_commit_reads_back_after_restart", "txn::crash::a_commit_answered_success_survives_a_kill"]

A document created in an explicit transaction whose commit answered success reads back in a new transaction, and again after the node stops in order and starts on the same directory. A commit answered success is also there after the process is killed with SIGKILL and started again (`defra.txn.crash_recovery.committed`).

# `defra.txn.commit_outcome.not_committed`: A refused commit leaves nothing and says `aborted`

- **Parents:** ["defra.txn.commit_outcome"]
- **Scenarios:** ["txn::commit_outcome::a_conflict_refusal_leaves_nothing_and_reports_aborted", "txn::commit_outcome::a_before_commit_refusal_leaves_nothing_and_reports_aborted", "txn::commit_outcome::a_store_refused_by_its_write_latch_reports_aborted", "txn::commit_outcome::an_autocommit_write_refused_by_the_write_latch_reports_aborted", "txn::commit_outcome::an_autocommit_graphql_write_refused_by_the_write_latch_exits_aborted", "txn::commit_outcome::a_full_storage_latch_keeps_aborted_on_the_next_graphql_write", "txn::commit_outcome::a_full_storage_latch_keeps_cli_aborted_on_the_next_graphql_write", "txn::commit_outcome::a_collection_delete_refused_by_the_write_latch_reports_aborted"]

A commit refused before anything is durable (a write conflict, a unique-index violation, a validation or ACP refusal, any error before the storage commit, or a storage refusal regolith documents as applying nothing: a stall, a closed store, a content mismatch, a panicking callback, or a typed write-latch refusal) answers `"outcome": "aborted"`, and none of its writes is visible. Every commit failure that is not `indeterminate` below is such a refusal: it keeps its HTTP status and text and carries `"outcome": "aborted"`, as `GET /api/v0/tx/{id}` then does. A store latched by an earlier failed log sync refuses every later explicit or autocommit write commit with `WalLatched`, and such a refusal is reported `aborted` because it applies nothing; a read-only commit reads its snapshot and is not a write refusal. When the latched source was full storage, the refusal keeps its 507 and `STORAGE_FULL` beside `aborted` on a REST write; a GraphQL mutation keeps the 200 its errors come in and carries `STORAGE_FULL` with `extensions.outcome: "aborted"` instead. A commit that loses a write conflict answers HTTP 409 with `{"error": "transaction conflict. Please retry", "outcome": "aborted"}`, and the CLI exits with status 3. `GET /api/v0/tx/{id}` then answers `{"outcome": "aborted"}`. This is also the class #3587's variant mapping gives a write refusal decided before any commit (invalid input, denial, a closed database), so both routes end in one classifier: the carried class wins where a commit decided one, and the variant mapping answers only refusals that never reached a commit.

# `defra.txn.commit_outcome.indeterminate`: A commit the node cannot vouch for says `indeterminate`

- **Parents:** ["defra.txn.commit_outcome"]
- **Scenarios:** ["txn::commit_outcome::an_injected_io_failure_at_commit_reports_indeterminate", "txn::commit_outcome::an_autocommit_write_that_fails_at_commit_is_all_or_nothing", "txn::commit_outcome::an_autocommit_write_that_fails_at_commit_carries_indeterminate", "txn::commit_outcome::an_autocommit_document_write_that_finds_the_store_full_keeps_its_code", "txn::http_commit_bound::an_http_commit_past_its_bound_answers_unknown_and_lands"]

A commit whose storage commit fails with an I/O error, corruption, a failed merge or an engine error the node does not know answers `"outcome": "indeterminate"` with the storage error's text, which for an I/O failure names it: `Input/output error (os error 5)`. The HTTP status stays what it was: 507 for full storage, 500 otherwise. A full store keeps its `STORAGE_FULL` code too, on a REST document write as on a commit: the outcome is carried beside the failure's kind, never in its place. The CLI exits with status 4. `GET /api/v0/tx/{id}` then answers `{"outcome": "indeterminate"}`. After the node starts again without the fault, the transaction's writes are either all there or all absent. A GraphQL write committed on its own carries `extensions.outcome: "indeterminate"` for the same failure. A commit whose node task ends without an answer (the node shuts down while it runs, or the task panics or passes its deadline) is `indeterminate` too, with the text `the node shut down before the commit answered` or `transaction task failed: <reason>`, since the commit may have started. The server's commit bound answers `503` with `"outcome": "indeterminate"` (`defra.txn.http_commit_bound`). At the client, a request that commits (any request other than GET, except a GraphQL query, a statement sent in an open transaction, a transaction begin and a transaction discard) is `indeterminate`, and the CLI exits with status 4, when its answer is a 408 (the server stops waiting, but the request runs on) or a 5xx other than 503 and carries no `outcome`, or when its answer did not come back whole after the request was sent (a timeout, a connection closed before or during the reply, a body cut off, whatever its status, a 503's included). An error answer whose body was cut off keeps its status in the error's text. An `outcome` the server sent wins. A success body that arrived whole but does not decode says nothing of the commit, so its error carries no outcome. A GraphQL query, a statement in an open transaction, a begin and a discard commit nothing, so their errors carry no outcome, not even one the server sent, and the CLI exits with status 1 for them. A request the client could not build, or whose connection never opened, never reached the server and carries no outcome.

# `defra.txn.commit_outcome.no_open_txn`: A commit that finds no open transaction reports what is known of it

- **Parents:** ["defra.txn.commit_outcome"]
- **Scenarios:** ["txn::commit_outcome::a_commit_on_a_finished_transaction_reports_retained_status"]

A commit of an ID that names no open transaction answers HTTP 404 `transaction not found`, as before, with the outcome its owner would read from `GET /api/v0/tx/{id}`: `aborted` after a discard, an expiry or a refused commit, and `indeterminate` when nothing is retained or the retained status is `committed` (a repeated commit cannot tell its caller that this request committed). A caller that does not own the transaction gets the same answer as for an ID that names nothing. A malformed ID has no outcome: it answers HTTP 400 `invalid transaction id`, and the CLI exits with status 1.

# `defra.txn.commit_outcome.no_resend`: A write the server may have applied is not sent again

- **Parents:** ["defra.txn.commit_outcome", "defra.http.write-outcome"]
- **Scenarios:** ["txn::commit_outcome::an_indeterminate_commit_is_not_resent", "txn::write_outcome::a_refused_graphql_write_carries_aborted"]

The HTTP client sends a write (a commit, a REST write, a GraphQL mutation) again only when the connection failed before the request was sent, or the answer's body says `"outcome": "aborted"`; no status alone is enough. A node that stops while it holds a request answers it 503 with `{"error": "node is shutting down", "outcome": "indeterminate"}`, since its handler may have committed; that answer is not resent and the CLI exits with status 4. A GET, or another safe method, commits nothing, so its 503 carries no `outcome`; that includes `GET /api/v0/graphql`, which refuses a mutation rather than run it (`defra.http.graphql_get_read_only`). A 408, a 429, an unmarked 503, any other 5xx answer, or a timeout after the request was sent goes back to the caller at once: an indeterminate commit reaches its caller as the I/O error, never as `transaction not found`, and the server sees one commit request. An unmarked 503 or a 429 says nothing of the commit, so the client concludes no outcome from it and the CLI exits with status 1. No HTTP write path returns 429 or an unmarked 503 for a write: admission queues the request instead of refusing it, which is why the status says nothing. A 408 is not resent because the server's request timeout drops only its wait: the handler and the commit it started run on. `POST /api/v0/graphql` answers a failed mutation, a commit failure included, with HTTP 200 and GraphQL errors, so there is nothing to resend. A commit is sent once whatever the answer: its failure is reported as the failure, never as a repeated commit's `transaction not found`. Every GET and every GraphQL query keeps the client's retries on 408, 429, 500, 502, 503 and 504, and on a timeout, the shutdown 503 included.

# `defra.txn.commit_outcome.cli_exit`: The CLI's exit status names the outcome

- **Parents:** ["defra.txn.commit_outcome"]
- **Scenarios:** ["txn::commit_outcome::a_conflict_refusal_leaves_nothing_and_reports_aborted", "txn::commit_outcome::a_before_commit_refusal_leaves_nothing_and_reports_aborted", "txn::commit_outcome::a_store_refused_by_its_write_latch_reports_aborted", "txn::commit_outcome::an_autocommit_graphql_write_refused_by_the_write_latch_exits_aborted", "txn::commit_outcome::a_full_storage_latch_keeps_cli_aborted_on_the_next_graphql_write", "txn::commit_outcome::an_injected_io_failure_at_commit_reports_indeterminate", "txn::commit_outcome::an_autocommit_graphql_write_that_fails_at_commit_exits_indeterminate", "txn::commit_outcome::a_commit_on_a_finished_transaction_reports_retained_status"]

`defradb client` exits 0 on success, 1 for an error with no commit outcome (as Go's does for every error), 3 when the server answered `"outcome": "aborted"`, and 4 when it answered `"outcome": "indeterminate"` or when the client concluded `indeterminate` itself for a request that commits ([`defra.txn.commit_outcome.indeterminate`](#defratxncommit_outcomeindeterminate-a-commit-the-node-cannot-vouch-for-says-indeterminate): a 408 or a 5xx other than 503 with no `outcome`, or an answer that did not come back whole after the request was sent). The server's answer is the `outcome` of a REST error body, or the `extensions.outcome` of a GraphQL mutation's errors, where `indeterminate` wins over `aborted` when they differ. Status 2 stays clap's usage error. Every failure still prints `Error: <message>` on stderr. The status is read from the typed outcome, the one the client parsed out of the `outcome` field (`query::txn::WriteOutcome`) or the one it concluded, not from any response header.

# `defra.txn.commit_outcome.statement_atomicity`: A failed statement in an explicit transaction leaves nothing of itself

- **Parents:** ["defra.txn.commit_outcome"]
- **Scenarios:** ["txn::commit_outcome::a_failed_statement_in_an_explicit_transaction_leaves_nothing_and_keeps_earlier_ones", "txn::unique_isolation::a_self_colliding_update_rolls_back_only_its_statement"]

In an explicit transaction, a document created by an earlier statement stays after a later statement fails, and the failed statement leaves nothing: a second create of the same document fails with `a document with the given ID already exists`, the transaction commits, and exactly one document reads back. A statement's failure carries no commit outcome, because the transaction is still open.

# `defra.document`: Documents

- **Parents:** ["defra"]

What a document is, how it is named (`defra.document.id`, in `document-id.md`), and how client values become its fields, beyond what Go's tests check.

# `defra.document.typed_nillable_arrays`: Typed lists fill nillable-element arrays

- **Parents:** ["defra.document"]
- **Scenarios:** ["mutation::add::field_kinds::typed_nillable_arrays::string_and_datetime_lists_fill_nillable_element_arrays"]

A `[String]` field given a string list (`["bafyA", "bafyB", "bafyC"]`) and a `[DateTime]` field given a time list (`2026-07-07T12:00:00Z`, `2026-07-08T12:00:00Z`) are stored with every element present, in order.

# `defra.document.float32_reopen`: Reopening a store preserves Float32 fields

- **Parents:** ["defra.document"]
- **Scenarios:** ["db::read::float32_reopen::float32_fields_keep_their_types_and_null_positions_after_reopen"]

After a store reopens, the document keeps its ID. Its `Float32` scalar and
lists still have their declared types, including the positions of null
elements. Reading them through GraphQL returns the same numbers and nulls.
A `Float64` field in the same document retains its greater precision.

# `defra.document.datetime_array_roundtrip`: An unrelated update preserves stored DateTime arrays

- **Parents:** ["defra.document"]
- **Scenarios:** ["mutation::add::field_kinds::typed_nillable_arrays::an_unrelated_update_preserves_stored_datetime_arrays", "db::read::index_string_timestamp::an_element_of_rfc3339_text_uses_the_datetime_array_index", "db::read::index_string_timestamp::a_rebuilt_datetime_array_index_matches_the_live_one"]

Updating an unrelated field on a document with stored `[DateTime]` and `[DateTime!]` fields succeeds without resending either array. Both arrays read back in their original order, with null elements in their original positions and every non-null element keeping the same numeric timestamp, including fractional seconds.

After building an index from stored `[DateTime!]` values, an element equality lookup matches the exact timestamp, not a neighboring timestamp with a different fraction. A later rebuild preserves the results of that lookup on the live index.

# `defra.document.optional_float_lists`: Optional float lists do not turn invalid numbers into nulls

- **Parents:** ["defra.document"]
- **Scenarios:** ["encoding_tests::optional_float_lists_reject_nonfinite_values_like_ordinary_lists", "encoding_tests::optional_float_lists_preserve_null_empty_and_number_tokens"]
- **Scope:** "document crate tests, not Testo: JSON input cannot express NaN or either infinity, or distinguish an absent Rust list from an absent element"

Rendering a present optional list of Float32 or Float64 values rejects any non-finite element with `NonFiniteFloat`, naming `NaN`, `+Inf` or `-Inf`, just as a required list does. This also holds for a later element and when reading a document as a map. An absent list is `null`, an empty list is `[]`, and genuine null elements stay null. Finite numbers have the same decimal tokens as in a required list.

# `defra.collection.deterministic_id`: Collection IDs are deterministic

- **Parents:** ["defra.collection"]
- **Scenarios:** ["collection::deterministic_ids::a_collection_beside_a_longer_namesake_gets_one_id"]

Adding `type Foo { name: String } type FooBar { name: String }` to a fresh node gives `Foo` the same version ID on every run, `bafyreigj37qgcjknekn3jqcmpai5ut6gqsfvjgczmu5iopkeeznjojbqri`, even though `Foo` is a name prefix of `FooBar`.

# `defra.collection.id_added_alone`: A collection added on its own has the ID it has in a batch

- **Parents:** ["defra.collection"]
- **Scenarios:** ["collection::id_added_alone::a_collection_added_after_its_target_has_the_id_of_one_call", "collection::id_added_alone::a_chain_added_one_collection_per_call_relates_by_collection_id", "collection::id_added_alone::an_indexed_relation_to_a_stored_collection_indexes_its_id_field"]

`AddCollection` with `type Book { title: String author: Author }`, sent after `type Author { name: String }` was added by an earlier call, gives `Book` the definition it has when both types are sent in one call: collection and version ID `bafyreieifr5ciohlbzxlrqy4laqdz7nsmnuxzqya44i2d22isyr7nyomja`, and an `author` field whose kind is the relation to `Author`'s collection ID, `bafyreibvcavbxqwimz5vdxe5q5href63g3skc6ytg45hm4fqh6wsx57wmq`. Either way `BookMutationInputArg.author` is the scalar `ID`, introspection answers, and a `Book` created with an `Author`'s docID is read back with its author. In a chain added one collection per call (`Country`, then `City { country: Country }`, then `Street { city: City }`), each relation's kind carries the collection ID `GetCollections` reports for its target. An `@index` on the relation is the index it is in one call as well: `type Book { title: String author: Author @index }` added after `Author` gives `Book`'s definition one index, named `Book__authorID_ASC`, over the field `_authorID` ascending.

# `defra.replication_filter.receive_gate`: A refused push is not fetched or stored

- **Parents:** ["defra.replication_filter"]
- **Scenarios:** ["db::merge::receive_gate::the_filter_sees_the_values_at_hand_and_keeps_a_head_alone", "db::merge::receive_gate::a_node_without_a_filter_has_no_gate", "p2p::sync::coordinator::access_tests::a_push_the_gate_refuses_on_arrival_stores_nothing", "p2p::sync::coordinator::access_tests::a_fetched_car_the_gate_refuses_is_not_imported", "p2p::sync::coordinator::access_tests::a_two_stream_push_the_gate_refuses_stores_nothing", "net::receive_gate::a_replicator_push_the_receive_gate_refuses_is_not_stored", "net::receive_gate::a_topic_push_the_receive_gate_refuses_is_not_stored"]

A node with a replication filter also asks it in the P2P receive path. On arrival (gossip, pushlog and a replicator's direct push), before the head is stored or a fetch registered, the filter sees the values of the blocks the head links that the node already stores; a composite head alone gives `{}`, so the filter keeps it. A refusal stores nothing and registers no pending DAG. On a fetched CAR, after CID verification and before import, the filter sees the CAR's values; a refusal imports nothing and discharges the root, so it is not fetched again. Each refusal adds one to the sync status's `receive_gate_refusals` once it is settled: an arrival refusal once it has stored no block; a fetched-CAR refusal once it has imported none of the CAR's blocks (the head kept on arrival stays stored) and its root is discharged. A fetched-CAR refusal whose root could not be discharged is not counted, and a document the gate keeps is not counted. The merge asks again as the backstop. A node without a filter installs no gate, and its receive path is unchanged.

# `defra.p2p.gossip_admission`: A gossip head refused at admission is kept or reported

- **Parents:** ["defra"]
- **Scenarios:** ["net::gossip_admission::a_gossip_burst_over_the_admission_limits_loses_no_document", "net::gossip_admission::a_gossip_head_past_the_deferral_budget_is_reported", "quarantine::gossip_drops_an_unpaid_repush_without_covering_the_root"]

Gossip has no reply and no retry, so a new gossip head a node refuses for its per-peer rate limit or its pending-DAG capacity is kept as a durable pending record that takes no slot, and is fetched once a slot frees: a burst over both limits loses no document. These records are bounded by bytes, per source peer (`gossip_deferral_peer_bytes`) and in all (`gossip_deferral_total_bytes`). If deferring a head would exceed either budget or require a new paid admission for a quarantined root, the node drops the head and reports a `p2p-gossip-head-dropped` event naming the peer and the root, so the application can resync it.

# `defra.p2p.car_reply_budget`: A rooted CAR above one reply budget completes over later requests

- **Parents:** ["defra"]
- **Scenarios:** ["net::multipart_car::a_document_above_one_car_reply_budget_replicates"]

A document whose rooted DAG carries more than the 60 MiB single-reply budget replicates to a fresh peer. The responder sends a CAR bounded by the reply budget, and the requester's missing-frontier loop asks for the remainder until the document is complete. In the scenario, seven 9 MiB String fields push one document above the budget, and the receiver reads every field after two fetches. The scenario runs with the in-process and Rust HTTP clients. The Go HTTP client is not exercised because Go nodes do not support the Rust sync counters, and the CLI client is not exercised because its 63 MiB query is one process argument and exceeds the operating system's argument-length limit.

# `defra.p2p.car_serve_lane`: A full CAR-serve lane waits and grants fairly

- **Parents:** ["defra"]
- **Scenarios:** ["net::car_serve_admission::concurrent_spokes_catch_up_through_a_single_serve_lane"]

A node serves at most `max_active_car_serves` CAR requests at once. A request that finds the lane full waits up to 500 ms in a room the size of the lane; one requester may fill at most one quarter of that room, with a minimum of one place. A freed slot goes to the waiting request whose requester has the fewest active serves, oldest first among equals. A request past its wait, or with no room, is answered busy, or has its stream closed if no rejection worker is free, and the requester retries another provider. Active serves are not capped per requester: the requester's `max_concurrent_dag_fetches` (four by default) bounds how many it starts, and only a released slot is granted fairly. With a one-serve hub and several spokes catching up together, every spoke converges and the hub reports a CAR-serve capacity of one.

# `defra.p2p.completion_lane`: A node handles a configured number of completion events at once

- **Parents:** ["defra"]
- **Scenarios:** ["net::completion_lane::the_configured_completion_capacity_reaches_the_node", "net::completion_lane::a_completion_capacity_out_of_range_is_brought_into_it", "a_document_sync_asks_as_many_peers_at_once_as_configured", "a_branchable_sync_asks_as_many_peers_at_once_as_configured", "max_active_completions_reaches_the_started_peer", "p2p_tests::sync_tuning_max_active_completions_reaches_node_dispatch_status"]

A node handles at most `max_active_completions` completion events (fetch completions, replies, peers connecting and leaving) at once, 16 by default, and a document or branchable collection sync asks at most as many peers at once: with a limit of one, the second peer is asked only once the first has replied. Replies to management requests are handled in the same slots, so under a low limit a busy node can report one as timed out after 30 seconds although the peer applied it. The limit is `--p2p-max-active-completions` (`DEFRA_P2P_MAX_ACTIVE_COMPLETIONS`), `net.p2p_max_active_completions` in `config.yaml`, which the flag wins over, the FFI's `max_active_completions`, where 0 keeps the default, and `SyncTuning::max_active_completions` for a `defra-node` embedder. The node's sync status reports the limit it runs with as `request_dispatch.completion_capacity`. No value is refused: outside the FFI a value of 0 runs as 1, and a value above 288230376151711743 (2^58 - 1; 2^26 - 1 on a 32-bit node) runs as that limit.

# `defra.p2p.large_update`: An update too large for gossip still replicates

- **Parents:** ["defra"]
- **Scenarios:** ["net::large_update::a_document_too_large_for_gossip_replicates", "net::large_update::an_update_too_large_for_gossip_replicates"]

A create or an update whose head block is larger than one pinc topic message holds (64 KiB) reaches the same peers a small one would, every subscriber of the collection connected to the writer: a document of a 160-field collection whose long field names make its head about 75 KB, created with every field set or updated in every field on one node, is queried with the same values on the other. Such an update goes to every connected peer as a signed direct PushLog request instead of a topic message; a peer that does not subscribe declines it, and the write's broadcast reports any subscriber that did not take it.

# `defra.p2p.peerless_broadcast`: A write no peer subscribes to is not a failed broadcast

- **Parents:** ["defra"]
- **Scenarios:** ["net::peerless_writes::writes_on_a_networked_node_with_no_peer_succeed", "net::peerless_writes::writes_reach_a_peer_subscribed_to_the_collection_topic_alone", "net::bounded_broadcast::peerless_writes_stay_bounded_under_small_topic_limit_and_resume_when_peer_connects", "db::merge::broadcast_mutator_broadcast::a_write_whose_gossip_is_not_admitted_is_counted_as_failed"]

A node with P2P on announces each committed write on its document and collection topics by default, or on its collection topic alone when `publish_document_topics` is `false` (peers that follow only a document topic without subscribing to its collection receive nothing in collection-only mode; collection blocks with no document ID never publish on an empty document topic in either mode). When no peer is connected, the node completes the broadcast immediately without signing or publishing on the transport, so standalone nodes never allocate topics or hold fanout joins in pinc's bounded topic table (a node therefore observes peer `JOINED`/`LEFT` topic events only for topics it subscribed to or published while connected) and resume announcing automatically once a peer connects. A topic no peer subscribes to reaches no one, which is not a failure, as Go publishes such a write silently. On a node with no other peer, creates, a batched create (one `add_` field given a list of documents, each of which is announced) and an update all succeed and read back, and the node's `p2p status` counts each of their broadcasts in `broadcast_announced_total` and none in `broadcast_failed_total`. When a peer subscribes to the collection topic but none to the document's, the usual case until a peer subscribes to that document, the write reaches that peer and its broadcast is not counted as failed either. A broadcast that does fail is counted in `broadcast_failed_total` and logged via the rate-limited summary (WARN or ERROR on the first failure per 60 s window, DEBUG inside the window); so is each root of a write whose gossip is dropped because the pending-gossip budget stayed full past its wait deadline. Its write still succeeds, since a write is announced once, when it commits, and gossip never retries it.

# `defra.p2p.bounded_broadcast_topics`: Collection-only broadcast and configurable pinc topic limits bound tracked topics

- **Parents:** ["defra"]
- **Scenarios:** ["net::bounded_broadcast::collection_only_broadcast_replicates_past_topic_limit", "net::bounded_broadcast::invalid_max_topics_is_refused", "db::merge::broadcast_mutator_broadcast::a_collection_only_broadcast_publishes_only_on_the_collection_topic", "defra_pinc::tests::topics::topics_full_is_classified_and_counted", "defra_pinc::tests::topics::fanout_holds_leave_room_for_subscriptions_under_small_max_topics", "defra_pinc::tests::topics::subscribed_publishes_do_not_consume_the_fanout_budget", "defra_pinc::tests::topics::publish_then_subscribe_does_not_consume_the_fanout_budget", "defra_pinc::tests::topics::invalid_max_topics_is_refused", "defra_pinc::tests::topics::collection_only_publishes_well_past_topic_limit_deliver_every_document"]

The endpoint's topic table limit is configurable in `1..=4096` (default 4096). A value outside `1..=4096` is refused instead of silently clamped, with `the pinc topic limit must be between 1 and 4096, not <count>`. Unsubscribed publish fanout joins are capped to a quarter of the configured limit (at least 1 when the limit is 2 or more, at most 64). When the topic table is full, synchronous publishing returns a typed topics-full refusal (including when either topic hits the limit in dual-topic mode or when the publish was coalesced) and counts the refusal in the transport's publish stats. With `publish_document_topics = false`, local document broadcasts publish only on the collection topic so opted-in nodes stay bounded by collection count and deliver every document past the topic limit while leaving room for new collections (nodes using the default dual-topic mode and shared hubs remain subject to the topic ceiling once peers connect).

# `defra.p2p.broadcast_drop_reporting`: Any failed local broadcast emits `p2p-broadcast-dropped` and rate-limits failure logs per node

- **Parents:** ["defra"]
- **Scenarios:** ["net::bounded_broadcast::broadcast_failure_emits_p2p_broadcast_dropped", "db::merge::broadcast_mutator_broadcast::a_failed_broadcast_emits_p2p_broadcast_dropped"]

Any locally originated write whose gossip broadcast fails (wait deadline passed, topic table full, connected-peer lookup error or timeout, transport error, or partial topic failure) is counted in `broadcast_failed_total` and emits `p2p-broadcast-dropped` on the node event bus so catch-up observers see the unannounced head. Asynchronous fire-and-forget failure logs are rate-limited per node into independent 60 s windows for expected failures (`WARN`) and unexpected failures (`ERROR`): the first failure in a window logs at its severity with the prior window's suppressed count, and repeated failures inside the window log at `DEBUG` so neither another node in the same process nor an expected transport failure suppresses an unexpected error log.

# `defra.p2p.cid_check`: A block that does not hash to its CID is refused on every arrival path

- **Parents:** ["defra"]
- **Scenarios:** ["net::sync::fetch_slots::a_reserved_priority_push_precedes_cid_verification", "p2p::sync::coordinator::access_tests::cid_check::a_pushed_head_not_matching_its_cid_is_refused", "p2p::sync::coordinator::access_tests::cid_check::the_receive_gate_leaves_a_head_not_matching_its_cid_to_the_ingest", "p2p::sync::coordinator::access_tests::cid_check::a_synced_block_not_matching_its_cid_is_refused", "p2p::sync::coordinator::access_tests::cid_check::a_fetched_car_with_a_block_not_matching_its_cid_is_refused", "p2p::sync::manager::process::gossip_deferral::tests::a_deferred_gossip_head_not_matching_its_cid_is_refused"]

A block the node admits for processing whose bytes do not hash to the CID it names is refused before anything of it is stored, whichever way it arrives: a PushLog (gossip, pubsub or a replicator's direct push), a gossip head kept for later, a block fetched by block sync, or a fetched CAR, which is refused whole. A CAR refused this way leaves its document waiting for another provider.

For a pushed head the node has not already merged, a decoded priority of `u64::MAX` takes precedence over CID verification. Even if the bytes do not match the announced CID, the reply is `block priority u64::MAX has no successor`. Otherwise a push that reaches CID verification and fails it is answered with `block CID verification failed for <cid>: content hash does not match`. Neither refusal stores a document. The receive gate does not turn a mismatched head into a handled skip. A push or gossip head shed before processing (for example, at the byte budget) is not checked.

# `defra.p2p.shutdown_sweeps`: Shutdown stops the P2P sweeps before the store closes

- **Parents:** ["defra"]
- **Scenarios:** ["pinc_sweep_shutdown::shutdown_ends_a_sweep_held_in_a_merge_before_the_store_closes", "post_commit::post_commit_tests::an_abort_waits_for_a_durable_retry_commits_post_commit_work"]

A node's shutdown stops the sweeps its P2P peer runs over the database, the governance sweep and, when it is on, the orphan block sweep, as P2P shuts down, and waits up to one second for each to end before it goes on. A sweep caught in the middle of a pass, even one waiting on a merge validator's verdict, ends there, its merge and that merge's transaction with it, before the node's workers stop and its store begins to close, so the close does not wait out its timeout for the sweep and shutdown returns well inside it. A sweep still running when that second is up stays aborted and ends when the workers stop, before the store closes. The abort lands only before a sweep merge's commit: a merge whose commit is durable still runs its post-commit work (the composite's release, ACP registration, field-block finalization, events) before the sweep ends, as a replay would find the block merged and never run that work again. The abort is the only stop that waits on that fence: the workers' own stop drops background work without consulting it, so a sweep still running when their stop comes can be dropped inside a committed merge's post-commit work, which then does not finish, and a hook it cuts short is reported as `post_commit_hook_cancelled`. The merges P2P's replication hands to the pool end as `defra.p2p.shutdown_merges` says.

# `defra.db.detached_work_lets_go_first`: A database call returns only after its own task let go of the database

- **Parents:** ["defra"]
- **Scenarios:** ["database::spawn::tests::a_reported_task_lets_go_of_what_it_holds_before_its_output_arrives"]

An index's create and its drop, by themselves or committed in a transaction, run their build or removal as a task of their own, so the work finishes even when the caller stops waiting. A call that waits for that task returns only after the task has let go of the database. A database closed and dropped after such a call then lets go of its store, so a store opened on the same directory in the same process opens, whether or not the database had a worker pool of its own. Without a pool, nothing else waits for the task. `DetachedReport.tla` models the order.

# `defra.commits`: Commit history queries beyond Go

- **Parents:** ["defra"]

`_commits` behaviour that Go's integration suite does not check.

# `defra.commits.height_filter`: Filtering commits on height

- **Parents:** ["defra.commits"]
- **Scenarios:** ["query::commits::with_height_filter::commits_filter_on_height_ranges"]

`_commits(docID: [X], filter: {height: …})` takes `_eq`, `_gt`, `_gte`, `_lt` and `_lte`, alone, combined in one condition, under `_and`, or under `_or`. A document created at height 1 and then updated twice has composite commits at heights 1, 2 and 3: `{height: {_gte: 2, _lte: 3}, fieldName: {_eq: "_C"}}` and `{height: {_gte: 2, _lt: 5}, …}` return heights 2 and 3, `{height: {_gt: 1, _lt: 3}, …}` returns 2, `{height: {_eq: 2}, fieldName: {_eq: "age"}}` returns the `age` commit at height 2, and an `_or` of heights 1 and 3 returns both. A range above every height (`_gt: 10`) or an empty one (`_gt: 10, _lt: 5`) returns no commits. Go returns `{"data": null}` for these filters.

# `defra.commits.field_name_neq`: Filtering commits on a field name they do not have

- **Parents:** ["defra.commits"]
- **Scenarios:** ["query::commits::with_filter_neq::commits_filter_field_name_neq_excludes_the_named_field"]

`CommitsFieldNameFilterArg` names its inequality operator `_neq`, as the standard query filters and Go do, and introspection lists `_eq`, `_in`, `_neq` and `_nin`. For a document with `name` and `age`, `_commits(filter: {fieldName: {_neq: "_C"}})` returns the `age` and `name` commits and not the composite one.

# `defra.commits.immutable_block`: Commits of a shared immutable block

- **Parents:** ["defra.commits"]
- **Scenarios:** ["query::commits::with_cid_immutable::commits_by_cid_list_every_immutable_field"]

The `@immutable` fields of a document share one block. `_commits(cid: <that block>)` returns one commit per immutable field (`author` and `kind` for `type Record { author: String @immutable kind: String @immutable body: String }`), and `filter: {fieldName: {_eq: "kind"}}` narrows it to `kind`. Each of those fields' commits is that block, with the field's own `delta`. Go has no `@immutable` directive.

# `defra.bm25`: BM25 full-text scoring

- **Parents:** ["defra"]

`BM25(query:, fields:)` scores each document on its `@fulltext` fields. defradb.rs only; Go has no full-text search.

# `defra.bm25.english_analysis`: English stemming and stop-word filtering

- **Parents:** ["defra.bm25"]
- **Scenarios:** ["query::bm25::simple::english_stems_inflections_and_filters_stop_words"]

Native and browser BM25 match `running` with `runs` on an English full-text field, and a query containing only `the` scores zero. English is the default when `@fulltext` omits `language`.

# `defra.bm25.browser_language`: Full-text language support by target

- **Parents:** ["defra.bm25"]
- **Scenarios:** ["query::bm25::simple::native_fulltext_retains_spanish_analysis", "query::bm25::simple::english_fallback_names_use_english_analysis"]

Browser full-text indexes accept every name that native resolves to English, including `en` and unrecognized names. Creating a browser full-text index with a recognized non-English language fails with `unsupported browser full-text language '<language>'; use 'english'`. Native full-text indexes retain their multilingual support.

Existing non-English indexes do not prevent ordinary browser reads, writes, replication, or index removal. The browser does not maintain their postings. BM25 queries targeting those indexed fields fail with `fulltext search error: unsupported browser full-text language '<language>'; use 'english'`. Rebuild those indexes before using their postings on a build with the corresponding analyzer.

# `defra.bm25.score`: Matching documents score above zero

- **Parents:** ["defra.bm25"]
- **Scenarios:** ["query::bm25::simple::only_articles_with_the_term_score_above_zero", "query::bm25::simple::a_term_in_any_listed_field_scores", "query::bm25::simple::an_unknown_term_scores_zero", "query::bm25::simple::a_score_is_named_by_its_alias_or_bm25"]

A document scores above zero when a term of `query` appears in any of `fields`, and exactly `0` otherwise, so an unknown term scores every document `0`. The score is returned under its alias (`score: BM25(…)`), or as `BM25` without one, and `filter: {_alias: {score: {_gt: 0}}}` keeps only the matching documents.

# `defra.bm25.owed_reindex`: Scores wait for a complete index

- **Parents:** ["defra.bm25"]
- **Scenarios:** ["index::owed_reindex::bm25_waits_for_the_rebuild_of_a_fulltext_only_collection"]

When a collection still needs a rebuild at the snapshot being searched, `BM25` on a field with a full-text index fails with `fulltext index for field '<field>' is not ready on collection '<collection>'`. This applies to both `@fulltext` and dynamically added indexes on the selected version, even when the collection has no other indexes. A field without a full-text index still contributes zero. Once the rebuild finishes, new queries score matches again.

# `defra.bm25.order`: Ordering by score

- **Parents:** ["defra.bm25"]
- **Scenarios:** ["query::bm25::simple::ordering_by_the_score_ranks_the_best_match_first"]

`order: {_alias: {score: DESC}}` puts the best-scoring document first and non-matching documents, at `0`, after it.

# `defra.bm25.filtered_cost`: A filtered search scores only its filter's index candidates

- **Parents:** ["defra.bm25"]
- **Scenarios:** ["query::bm25::filtered_cost::a_scalar_filter_bounds_the_documents_scored", "query::bm25::filtered_cost::an_in_filter_bounds_the_documents_scored", "query::bm25::filtered_cost::a_composite_prefix_bounds_the_documents_scored", "query::bm25::filtered_cost::a_unique_index_bounds_the_documents_scored", "query::bm25::filtered_cost::a_filter_matching_nothing_scores_nothing", "query::bm25::filtered_cost::a_narrowed_search_scores_as_the_full_one_does", "query::bm25::filtered_candidates::update_moves_a_document_into_the_filter_and_changes_text", "query::bm25::filtered_candidates::writes_earlier_in_the_transaction_are_candidates", "query::bm25::filtered_candidates::in_null_and_mixed_filters_keep_every_score", "query::bm25::filtered_candidates::composite_prefix_keeps_every_score", "query::bm25::filtered_candidates::unique_index_keeps_every_score", "query::bm25::filtered_candidates::index_created_after_the_transaction_began", "query::bm25::filtered_acp::docs_scored_does_not_count_documents_the_reader_cannot_see", "query::bm25::filtered_acp::docs_scored_under_a_limit_counts_only_what_the_reader_was_given", "query::bm25::filtered_acp::docs_scored_does_not_count_documents_a_scan_condition_drops", "query::bm25::filtered_acp::docs_scored_with_two_searches_hides_the_documents_from_both", "query::bm25::filtered_acp::docs_scored_in_a_nested_selection_counts_only_what_the_reader_was_given"]

When `BM25` is selected on a collection whose query also filters on an indexed scalar field, the search scores only the documents the filter's index names (its candidates); a condition the index does not serve may still discard candidates after they are scored. The rows and scores it returns are the ones it returns without the narrowing. An equality (`user_id: {_eq: …}`), a set (`{_in: […]}`), a null equality and the first field of a composite or unique index each bound the work, whether the documents were written before the transaction or in it; a filter that no index serves, a relation filter, a filter that waits for the score itself, a `groupBy`, a document ID selection and a query that shows deleted rows score the whole collection, which is slower and equally right. The plan reports how many documents it scored. Under access control that count covers only the scored rows that reached the search, which are rows the caller may read, however the query is shaped: the plan checks access below each search, so a document the caller cannot read, one a limit never pulls and one a condition drops are all left out of it. A search on a nested selection's own fields is scored after the plan runs, so its plan reports `docsScored: 0`.

# `defra.bm25.relation_fields`: Scoring across a relation

- **Parents:** ["defra.bm25"]
- **Scenarios:** ["query::bm25::relation_paths::a_parent_field_scores_its_children", "query::bm25::relation_paths::child_fields_score_their_parent_and_order_it"]

A field path can follow a relation in either direction: `fields: ["file.content"]` scores a `Function` on its file's text, and `fields: ["functions.name", "functions.content"]` scores a `File` on its functions' text, which `order: {_alias: {score: DESC}}` can sort by.

# `defra.bm25.nested_selection`: Scores on a nested selection

- **Parents:** ["defra.bm25"]
- **Scenarios:** ["query::bm25::relation_paths::a_nested_one_to_many_selection_scores_each_child", "query::bm25::relation_paths::a_nested_one_to_one_selection_scores_the_parent", "query::bm25::relation_paths::a_nested_selection_filters_and_orders_by_its_score"]

`BM25` can be selected on a nested one-to-many (`File { functions { score: BM25(…) } }`) or one-to-one (`Function { file { score: BM25(…) } }`) selection, and that selection can filter (`filter: {_alias: {score: {_gt: 0}}}`) and order (`order: {_alias: {score: DESC}}`) by its score.

# `defra.bm25.nested_page`: Paging by a nested score

- **Parents:** ["defra.bm25"]
- **Scenarios:** ["query::bm25::relation_paths::nested_pages_rank_the_sum_of_all_fields"]

When a parent orders its children by `score: BM25(query: "rust", fields: ["name", "content"])` descending, each child's score is the sum of its scores on all listed local fields, even if it leads on none of them. `offset` and `limit` return the same children, in the same order and with the same scores, as that slice of the unbounded ranking. An offset past the last child returns an empty list without an error. `fields: []` fails with `parse error: BM25 requires a non-empty 'fields' argument`.

# `defra.bm25.relation_acp`: A relation path scores only from documents the reader can read

- **Parents:** ["defra.bm25"]
- **Scenarios:** ["query::bm25::relation_acp::a_relation_path_scores_only_from_documents_the_reader_can_read", "query::bm25::relation_acp::docs_scored_counts_only_roots_scored_from_documents_the_reader_can_read", "query::bm25::relation_acp::a_transaction_scores_only_from_documents_the_reader_can_read", "query::bm25::relation_acp::a_function_written_in_a_transaction_scores_only_for_its_owner", "query::bm25::relation_acp::a_policy_on_the_root_collection_does_not_widen_the_leaf", "query::bm25::relation_acp::a_path_to_the_document_a_root_points_at_scores_only_from_readable_ones", "query::bm25::relation_acp::a_one_to_one_path_scores_only_from_documents_the_reader_can_read", "query::bm25::relation_acp::a_path_through_a_document_the_reader_cannot_read_does_not_score", "query::bm25::relation_acp::a_nested_selection_scores_its_path_only_from_documents_the_reader_can_read", "query::bm25::relation_acp::a_nac_admin_bypass_scores_and_a_read_only_identity_does_not", "query::bm25::relation_acp::a_path_through_a_chunk_collection_scores_only_from_a_readable_source", "query::bm25::relation_acp::an_app_read_validator_hides_the_leaf_from_a_relation_path", "query::bm25::relation_acp::a_remote_dac_owner_scores_her_owed_function_in_her_transaction"]

A `BM25` field path that crosses a relation (`fields: ["name", "functions.name"]`) scores a root only from the related documents the reader may read. Every document the path passes through or ends at, other than the root, counts only if the reader may read it, by the same decision a read of that collection makes: its access policy, an application read check and, for a reader holding `bypass-dac`, the bypass. A related document the reader cannot read adds nothing to the root's score, so a root readable on its own scores `0` for a term that only such documents hold, as one with no related documents does, and a path through an unreadable middle document scores nothing for the documents beyond it. A document whose check cannot be answered is left out, and a strict read fails the search with the error a read of it fails with; an error from an application read check fails the search, as it fails a read. On a node using a remote document ACP, the reader also reads a document her own transaction wrote that the ACP does not know yet. A path whose middle hop is a `@chunk` collection is gated by the chunk's own application read check and by its source document, which the path continues through. This holds in autocommit and in an explicit transaction, where the reader also reads a document the transaction itself wrote under their own identity. The path's own root is checked as before: the plan drops a root the reader cannot read, whatever its related documents. The plan's `docsScored` for a root that is not under access control counts the roots scored from documents the reader may read, and under access control the scored rows that reached the search.

The corpus statistics behind a score (the number of documents, their average length and each term's document frequency) are taken over the whole collection of each field searched, not over the documents the reader may read, as they are for a search on a collection's own fields. A readable document therefore scores the same for every reader, and no reader's score is made of a document they cannot read. This is a decision (Fred Carle's) with a known cost: a term's document frequency counts unreadable documents, so a reader who can write a public document holding a term can infer roughly how many hidden documents hold it (a term-count oracle); the same holds for a search on a collection's own fields. Restricting the statistics to the reader would hide that, at the cost of a different score for each reader and of reading the whole collection's access policy for every search.

# `defra.p2p.shutdown_merges`: Shutdown stops the merges P2P started before the database closes

- **Parents:** ["defra"]
- **Scenarios:** ["net::p2p_merge_shutdown::a_replicated_merge_held_at_shutdown_ends_before_the_close_and_merges_after_a_restart", "p2p_merge_shutdown::shutdown_ends_a_replication_merge_held_in_a_validator_before_the_close"]

A node's shutdown stops every merge its P2P replication handed to the database's worker pool, as P2P shuts down, and waits up to one second for them to end before it goes on. A merge that has not started runs nothing; one in the middle of its transaction, even one waiting on a merge validator's verdict, ends at its next poll and its transaction rolls back. Each such merge ends before the database starts to close, so the close does not wait out the pool's stop deadline for it and shutdown returns well inside it. A merge stopped before it committed keeps its block pending, and the next start merges it again. A stop never cuts off a merge that committed: the work its commit registered for after it (its events, ACP registration, replica settlement) runs to its end first, since a replay would find the block merged and not run that work again. A merge stuck in one storage call past that second, or still queued behind a worker busy with one, ends at its next poll or runs nothing when its worker reaches it, before the store closes.
