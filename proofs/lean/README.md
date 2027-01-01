# Convergence Proofs

The proof split is intentional:

- TLA+ (`proofs/tla/Convergence.tla`) models distributed delivery: partitions,
  reconnects, retry markers, durable pending records, and restart.
- Lean (`proofs/lean/`) models the local merge/apply state machine after delivery.

## Lean Theorems

Chained downsample windows (`SparseRollup`):

- `coverage`: `[propext, Classical.choice, Quot.sound]`.
- `waitForTail`, `gap`, `empty`: `[propext]`.

Subscription root routing (`SubscriptionRootOpen`):

- `similarity_refused`, `underscore_is_collection`, `encrypted_refused`, `unknown_collection_refused`, `existing_underscore_opens`, `semantic_error_stays_streamed`, `inline_stays_streamed`, `unknown_underscore_message`, `ambiguous_operations_refused`: no axioms.
- `accepted_has_scope`, `invalid_root_count_stays_plain`, `cyclic_stays_plain`, `over_budget_stays_plain`, `selected_kind_exactly_one`: `[propext]`.

Subscription root walk (`SubscriptionRootMemo`):

- `deeper_path_refused`, `direct_zero`: no axioms.
- `child_is_covered`, `reuse_counts_each_path`, `rejected_roots_not_cloned`, `named_zero`: `[propext]`.
- `memo_hit`, `expansions_bounded`: `[propext, Quot.sound]`.

Run:

```bash
cd proofs/lean
lake build -R
```

A new top-level `.lean` file is built with no lakefile edit; `-R` makes Lake
list the directory again (it caches the elaborated lakefile, so without `-R` a
newly added file is not seen). After a rebase that adds or deletes a proof, a plain
`lake build` can fail with `no such file or directory`; `lake build -R` fixes it.

The model proves:

| Theorem | Meaning | Rust source |
|---|---|---|
| `ProjectionContext.projection_requires_database`, `foreign_owner_refused`, `absent_owner_skips` | Only the DB's owner context projects. A foreign context is refused; an absent context skips projection. | `crates/database/db/src/document_projection.rs` |
| `NodeSigningChoice.default_build_unchanged`, `identity_only_runs_as_caller`, `identity_only_never_signs`, `identity_only_never_refused` | A node's identity and its signing are separate: an identity-only node runs each request as its caller and never signs, and a node built without `with_identity_only` runs requests as before. | `crates/entry-points/defra-node/src/lib.rs`, `crates/entry-points/defra-node/src/assemble.rs` |
| `SleepTicks.covers` / `first` / `bounded` | A sleep uses the first whole tick covering its duration and never wraps the deadline. | `crates/foundation/workers/src/worker/timers.rs` |
| `NodeSigningChoice.execute_as_keeps_the_caller`, `execute_as_signs_as_the_caller`, `execute_as_unsigned_without_signing`, `execute_as_refuses_a_missing_signer` | `ScopedNode::execute` signs with the node key without making the request act as the node, keeps the caller's identity and DAC bypass, stays unsigned when signing is disabled, and refuses when the configured signer is missing. | `crates/entry-points/defra-node/src/node_core/execute.rs`, `crates/entry-points/defra-node/src/signed_query/mod.rs` |
| `NodeSigningChoice.begin_and_execute_agree`, `owner_before_disagreed`, `default_owner_unchanged` | A transaction the node begins and every request the node runs in it, signed or not, agree on its owner: the node's principal, no one on an identity-only node. The old owner (the DID whenever the node had one) disagreed on an identity-only node; a default build owns its transactions as before. | `crates/entry-points/defra-node/src/lib.rs`, `crates/entry-points/defra-node/src/signed_query/mod.rs`, `crates/entry-points/defra-node/src/ops/request.rs` |
| `RequestDrain.start_keeps_permit`, `finish_keeps_permit`, `dropped_waiter_keeps_permit`, `expired_task_loses_permit`, `task_guard_survives_cancellation`, `caller_guard_is_abandoned`, `begin_open_has_owner`, `abandoned_begin_is_closed` | A running worker keeps its admission, and an edge-admitted commit task owns its guard when the caller stops waiting. | `crates/entry-points/defra-node/src/signed_query/mod.rs`, `crates/entry-points/defra-node/src/transaction.rs` |
| `lwwState_merge_comm`, `lwwState_merge_assoc`, `lwwState_merge_idem` | LWW is a join over the deterministic priority/value key. | `crates/building-blocks/crdt/src/field/lww.rs` |
| `word64Add_comm`, `word64Add_assoc` | Int64 counter accumulation is order-independent under wrapping addition. | `crates/building-blocks/crdt/src/field/counter.rs` |
| `word64Add_not_idempotent` | Raw counter merge is not idempotent. Duplicate suppression is not local to `CounterField::merge`. | `crates/building-blocks/crdt/src/field/counter.rs` |
| `OptionalList.present` / `missing` / `reject` | A present optional list uses the required-list number tokens and errors. An absent list, not a failed conversion, renders as null. | `crates/building-blocks/document/src/encoding.rs` |
| `appliedSet_merge_*` | The durable merged-CID/applied set is the idempotent layer used for duplicate suppression. | `crates/database/db/src/merge/merge_handler/field_ops.rs` |
| `MergedCompositeGeneration.recorded_at_current_is_merged`, `late_record_preserves_hit`, `older_generation_is_stale`, `stale_entry_does_not_count`, `unrelated_entry_survives` | A merged-composite cache entry counts only at the document generation in which it was recorded; purge or truncate advancing the generation makes the old entry stale while a late older record keeps a newer entry and unrelated entries stay unchanged. The collection-block cache follows the same rules. | `crates/database/db/src/database/mod.rs`, `crates/database/db/src/merge/merge_handler/{collection,composite,mod}.rs` |
| `PurgedRegister.resync_after_delete_takes_the_offer`, `surviving_register_wins`, `own_registers_are_covered`, `other_documents_are_untouched` | A purge deletes every field register of its document and none of another's, so the history a peer offers next decides the value; a register left behind would win over it. | `crates/engine/storage/src/keys/crdt.rs`, `crates/database/db/src/collection/ops/{mod,purge}.rs`, `crates/database/db/src/collection/ops/truncate/all.rs` |
| `CTypeByte.keep` / `refuse` / `noAlias` | A JSON CRDT code must fit a byte. An unknown byte stays intact; a wider code cannot alias a field type. | `crates/foundation/schema/src/ctype.rs` |
| `composite_merge_*` | Composite local state merges componentwise from the LWW and applied-set components. | `crates/building-blocks/crdt/src/stored.rs` |
| `CrdtField.swap` / `two_converge` / `three_converge` | Generic reusable core (`DefraConvergence/CrdtField.lean`): for ANY commutative-associative merge, the fold is order-independent (replicas applying the same multiset converge). | — (field-agnostic) |
| `CrdtField.dup_absorb` / `nonidem_has_dup_witness` | Idempotence is the dedup dividing line: idempotent ⇒ re-delivery-safe (no dedup); ¬idempotent ⇒ a duplicate changes the result (must dedup). | — |
| `CounterReconcile.counterCM` + `counter_not_idempotent`; `PriorityReconcile.lwwCM` + `lww_idempotent` | Both fields fully instantiate the core: the counter (op-based, `Int +`, **not** idempotent ⇒ must apply each delta once — the algebraic root of the #4935 double-apply) and LWW (state-based join, **idempotent** ⇒ re-delivery-safe). | `crates/building-blocks/crdt/src/field/{counter,lww}.rs` |
| `KeySnapshot.present` / `empty` / `shortened` | The router indexes the same eligible peers it counted, even if the monitor advances. | `crates/foundation/workers/src/pool/routing.rs` |
| `MixedField.mixedCM` + `mixed_two_converge` / `mixed_three_converge` + `mixed_not_idempotent` | Same-document `Counter × LWW` is a componentwise product of the two #1041 field instances. It converges when both components receive the same operations, but the product is still non-idempotent because the counter component still needs exactly-once dedup. The cross-field stale whole-document materialization hazard is modeled red/green by `MixedFieldMaterialization.tla`. | `crates/building-blocks/crdt/src/stored.rs`; `crates/building-blocks/crdt/src/field/{counter,lww}.rs` |
| `DiskAnnCodes.get_returns_inserted` / `get_in_bounds` / `insert_refuses_other_length` | Resident DiskANN codes in one flat array: with equal lengths and distinct ids each read returns its own code, every slot's slice is inside the array, and a code of another length is refused. | `crates/database/db/src/index/vector/engine/diskann/cache.rs` |
| `DiskAnnCodesOnly.reconstructed_equals_kept` / `training_drop_preserves_reads` / `reconstructed_vector_is_prepared` / `updated_document_ranks_by_the_new_vector` / `cleared_document_is_a_tombstone` / `kept_copy_ignores_the_document` / `fill_idempotent` | A trained DiskANN node with no copy of its vector (`codesOnly`) is rebuilt from its document as exactly the vector the index would have kept; stripping the copy at training changes no read; a cleared or deleted document reads as a tombstone; a collection that may not drop vectors reads its kept copy, not the document. | `crates/database/db/src/index/vector/store/kv.rs`, `crates/database/db/src/index/vector/documents.rs` |
| `VectorMemoryBudget.take_within_limit` / `take_conserves` / `replace_within_limit` / `replace_conserves` | A vector-budget charge and a replacement of one copy's charge by another's never pass the limit, and the counter changes by exactly the room taken or replaced. | `crates/database/db/src/index/vector/budget.rs` |
| `VectorCacheReclamation.run_accounted` / `run_within` / `read_table_is_counted` / `no_room_while_read` / `readers_drain` / `freed_table_frees_nothing` / `reload_reserves` | Through any order of reclaiming, readers leaving, other caches taking and giving room, and reloads: the budget's counter is exactly what is in memory and never passes the limit, a reclaimed code table stays counted and its room is refused to others while a search reads it, its bytes leave the counter once when the last reader lets go, and a reload afterwards takes room again only if it fits. | `crates/database/db/src/index/vector/engine/diskann/cache.rs`; `crates/database/db/src/index/vector/budget.rs` |
| `VectorDropPending.page_is_ordered_prefix` / `page_within_cap` / `runs_delete_only_selected_positions` / `sparse_page_work_within_cap` | A vector cleanup page takes the ordinary keys first and gives the pending log only the room left; inclusive truncations cover exactly the picked rows, so holes do not spend any of the page. | `crates/database/db/src/index/vector/store/kv.rs` |
| `ViewRefusal.refusal` / `released` | A refused commit awaits the direct abort list; a successful commit invokes only the success list. | `crates/engine/datastore/src/txn.rs` |
| `StoreCompactionSlices.tile_exactly_once` / `merge_neighbours_exactly_once` / `splice_ascending` / `halving_ascending` | The slices a store compacts in cover every key exactly once, with no gap and no overlap: for any ascending cuts, after merging any neighbours, and after cutting a slice in two at a point between its first and last key. | `crates/engine/storage/src/backends/regolith/compaction/slices.rs` |
| `OrderedUnion.noPrefix` / `keepPrefix` / `swap` | A union of index scans supplies no ordered prefix. A single scan keeps its prefix. For two matching ages, swapping the branches changes neither the ascending nor the descending winner. | `crates/engine/query/src/planner/builder/mod.rs`; `crates/engine/query/src/planner/builder/index_methods.rs` |
| `DocumentMaterialization.active_age_after_delete_keeps_deleted` / `delete_active_age_converge` | Document status is a component of materialization: active field rematerialization may update retained bytes, but cannot clear a tombstone. | `crates/database/db/src/merge/merge_handler/composite_persist.rs`; `crates/foundation/defra-core/src/block_delta.rs` |
| `RetrySchedule.new_valid` / `new_accepts_valid` / `cap_mem` / `cap_positive` / `cap_follows_ladder` / `cap_repeats_last` / `default_accepted` | A replicator retry ladder is accepted exactly when it is non-empty and positive, kept as given, and every retry waits one of its rungs: rung `n` for attempt `n`, then the last rung for every attempt past it. | `crates/engine/storage/src/stores/retry_info.rs` |
| `HttpClient.credentials_stay_with_their_origin` / `at_most_limit_plus_one_exchanges` / `endless_redirects_fail` / `same_origin_redirect_keeps_credentials` / `cross_origin_redirect_strips_credentials` | Across any chain of redirects, a credential from the request or the client's defaults is sent only to the request's own origin (scheme, host and port), a proxy credential only on its own hop; a request makes at most eleven exchanges. The witnesses `per_hop_defaults_leak`, `host_only_downgrade_leaks`, `host_only_port_leaks` and `unlimited_runs_past_the_limit` show each guard is needed. | `crates/building-blocks/net/src/http/client.rs` |
| `HttpClient.BodyDeadline.ends_after_timeout` / `at_most_one_timeout` / `deadline_wins_over_a_ready_piece` / `never_waits_past_the_deadline` / `no_timeout_before_the_deadline` / `no_limit_no_timeout` | A body stream gives one timeout once the limit passes, even with a piece ready, then only its end; `old_reads_after_timeout` and `late_reads_past_the_deadline` are the code before each fix. | `crates/building-blocks/net/src/http/response.rs` |
| `RetrySchedule.restart_rung_le_one` / `restart_never_later` / `restart_within_first_rung` / `restart_respects_backpressure` / `bump_climbs` | A delivery returns a peer's retry clock to the first rung at most, never later than its deadline, and never before the receiver's backpressure deadline; a failed pass climbs one rung. | `crates/engine/storage/src/stores/retry_info.rs` |
| `TxnAdmission.embedder_admits_every` / `byIdentity_admits_iff` / `byIdentity_turns_away_stranger` / `admits_beginner` / `default_is_byIdentity` | An embedder registry lets every request into its transactions; an identity registry, the default, lets in exactly the identity that began one; the beginner always gets in. | `crates/database/db/src/txn/registry/mod.rs` |
| `RollupClaims.replace` / `preserve` / `scope` | Removing a rollup frees only its own series in its own view. | `crates/database/db/src/collection/series.rs` |
| `PincHybridIdentity.invalid_ed25519_half_is_refused` / `invalid_ml_dsa_65_half_is_refused` / `missing_hybrid_public_key_is_refused` / `mismatched_hybrid_public_key_is_refused` / `mismatched_legacy_public_key_is_refused` / `mismatch_is_checked_before_length` / `legacy_origin_without_key_still_verifies` / `hybrid_node_id_encoding` / `legacy_node_id_encoding` / `same_seeds_same_identity` / `different_ml_dsa_seed_different_identity` / `independent_ml_dsa_seed_is_kept` | A hybrid origin needs both signatures, its source key and a key binding to the node id; a legacy origin needs only its Ed25519 half and may omit its key, but a key it carries must bind to its node id. A key that does not bind is refused before any length check. A hybrid node id prints as `04.` and 64 hex characters, a legacy one without the prefix. The same two stored seeds name the same identity, changing only the ML-DSA-65 seed changes it, and that seed is kept as stored. | `crates/database/pinc/src/identity.rs`, `crates/database/pinc/src/serve.rs`, `crates/database/pinc/src/topics.rs` |
| `ProviderHealth.rank_perm` / `rank_keeps_healthy_source_first` / `rank_all_healthy` / `next_delay_in_range` / `stale_starts_over` / `forget_keeps_fresh` / `forget_drops_stale` | Ranking a root's fetch providers only reorders them and keeps a healthy announcer first; a fast-failure cool-down stays within 2..30 s, starts over once stale, and pruning drops exactly the stale entries. | `crates/database/p2p/src/sync/coordinator/provider_health.rs` |
| `LocalFetchPermit.released_before_send` / `release_preserves_queue` | A locally complete fetch returns its peer permit before waiting to send its merge event, without changing queue occupancy. | `crates/database/p2p/src/sync/coordinator/dag_fetcher.rs` |
| `UniqueRefusal.autocommit_loser_is_unique` / `explicit_loser_is_conflict` / `code_injective` / `message_injective` / `modes_differ` | The loser of a unique race is told by its commit mode: an explicit transaction hears `transaction conflict. Please retry` with no code, an autocommit write a unique violation with `UNIQUE_CONSTRAINT_VIOLATION`; the two refusals differ in code and message. `Conformance.lean` binds them to the Rust constants. | `crates/engine/query/src/executor.rs`, `crates/database/db/src/error/mod.rs` |
| `Arbitration.roll_le_bound` / `troll_le_bound` / `record_first` / `troll_full` / `iter_monotone_up` / `iter_stays_below` / `decay_geometric` / `troll_decay_up` / `troll_decay_down` / `dither_mean` / `expected_useful_le` | The arbitration estimators stay within what they were fed (no overflow), take their first sample as is, approach a steady input without overshoot, decay geometrically (per sample, or by `2^(-Δt/H)` per unit of time), move by their exact share on average under the dither (so a sub-unit share never freezes them), and the expected time to a useful fetch is at most 64 fetches' cost. | `crates/database/p2p/src/sync/arbitration/` |
| `Arbitration.bucket_order_any_score` / `bucket_apart_keeps_order` / `inversion_within_bucket` / `same_score_keeps_due_order` / `rearmed_root_goes_behind` | Ordering due roots by (1 s bucket, score, due time) keeps bucket order for any score: a root is passed only by roots due less than one bucket after it (`ACT_AttemptsStartInDueOrder` at bucket resolution), and a root re-armed a backoff of at least a bucket still queues behind (`ACT_EndedAttemptQueuesBehind`). | `crates/database/p2p/src/sync/arbitration/due_order.rs` |
| `Arbitration.table_is_floor` / `table_decreasing` / `table_wraps` / `weight_le_one` / `weight_full_after_silence` / `weight_zero_gap` / `weight_first_ms` and the side conditions on the constants | The Q16 weight table is exactly `⌊65536 · 2^(-i/64)⌋` and falls step by step, the interpolated Q32 weight never exceeds one, a long silence starts the estimate over, a zero gap (a clock gone backwards) moves nothing and a 1 ms gap already moves something; the side conditions hold on the values `Conformance.lean` binds to the Rust constants. | `crates/database/p2p/src/sync/arbitration/{mod,ewma}.rs` |
| `MembershipOrder.all_rows` / `page` / `first_page` | Order each matching suffix before taking a page from reversed membership lookups. | `crates/engine/query/src/planner/index_selection/conditions.rs` |
| `AllScanEmptyArray.all_scan_complete` / `all_scan_sound` / `value_scan_iff` / `value_scan_skips_empty` / `neg_scan_finds_empty` / `any_scan_complete` / `nil_not_all` / `empty_all` / `empty_arrays_never_clash` / `neg_no_entry_misses_empty` / `neg_all_negative_misses_inner` / `neg_skip_marker_misses_empty` / `same_path_scan_complete` / `neg_split_paths_miss_empty` / `pinned_scan_complete` / `neg_mixed_scan_misses` / `narrowed_scan_complete` / `neg_unguarded_scan_misses` / `chosen_scan_pins` / `chosen_scan_complete` / `neg_nin_pin_misses` / `neg_bare_path_pin_misses` / `entry_scan_complete` / `neg_null_eq_scan_misses` / `separate_any_complete` / `neg_joined_any_misses` / `clause_scan_complete` / `neg_cross_clause_filter_misses` / `neg_in_object_member_misses` / `neg_property_under_all_answers` | `_all` finds every matching document, empty arrays through their marker; other scans never return an empty array, while a bare negative scan reads the marker; a null array never matches `_all`; empty arrays never clash in a unique index. The old writer, which stored nothing for `[]`, misses them, and so does a negative op under `_all`, a bare `_ne` that skips the marker, or a marker lookup at a path other than the one scanned. A scan tests a `_like` pattern only at the path it reads and, under `_any`, only from its own clause; a full scan is pinned only by a condition that a missing path fails and that is not a bare negative at a path; bounds from two `_any` clauses are never joined. A null check at a path, an `_in` with an object member and a property under `_all` each make the index answer differ from a full scan, so the planner sends them to a full scan. | `crates/building-blocks/document/src/{json_leaf,normal}.rs`, `crates/engine/query/src/planner/index_selection/{filter_to_scan,conditions,json_empty_array,path_bounds,types}.rs` |
| `CollectionCacheLayers.add_view` / `remove_view` / `fold_view` / `populate_view` / `add_recent_bounded` / `add_recent_names_nodup` / `remove_recent_names_nodup` / `names_nodup` / `len_eq_names_length` | The transaction collection cache's folded and recent layers answer exactly like one map; every name is reported once, the reported length is the size of the view's domain, and the recent layer a load copies stays within its bound. | `crates/database/db/src/collection/cache.rs` |
| `WorkerAutoCount.never_zero` / `within_usable` / `at_most_performance` / `efficiency_absorbs` / `performance_gives_rest` / `no_performance` | Auto sizing honors the quota and the floor of one. Efficiency cores absorb the set-aside first; performance cores give up exactly the uncovered share before the cap and floor. When there are no performance cores, the count is the usable CPUs less the set-aside, with a floor of one. | `crates/foundation/workers/src/placement/mod.rs` |
| `ExplainPrediction.rows_bounded` / `doc_fetches_match_rows` / `rows_covered_by_field_fetches` / `scan_uses_plan_rows` / `index_uses_index_rows` | Prediction reports capped scan costs and derives document and field fetches from that same row count. | `crates/engine/query/src/runner/explain/predict.rs` |
| `PieceList.decode_encode` / `encode_injective` / `spec_survives_decode` / `decode_trailing` / `root_commits` / `decode_refuses_empty_entry` / `neg_decode_reads_empty_entry` / `decode_refuses_over_ceiling` | A list's layout version, its cut spec and its pieces read back from the bytes it writes, so one root names one cut of one value; bytes past the last piece are refused, and so is a piece of no bytes or one past the ceiling, which the same entry bytes would read without the check. | `crates/foundation/pieces/src/list.rs` |
| `PieceList.locate_iff` / `locate_inside` / `locate_absolute` / `region_some_iff` / `region_first_le_last` / `region_inside` | The walk answers a byte with the piece holding it and its offset inside, and adds up the pieces before it plus that offset to exactly the byte asked for; a range names the pieces it covers, first before last, with a skip and a reach that lie inside those pieces. | `crates/foundation/pieces/src/list.rs`, `crates/foundation/pieces/src/offset.rs` |
| `PublicationOrder.decode_encode` / `encode_injective` / `decode_refuses_other_length` / `decode_refuses_short_and_long` / `other_handle_never_stale` / `same_handle_stale_iff` / `refused_from_written_order` | The order stored beside a tree's roots (the publishing handle as 16 bytes, then its put generation as 8, each biggest byte first) reads back as the handle and generation written, so the bytes name one of each. Bytes of any other length are refused as malformed, one byte short or over included. A publication is stale only against its own handle's later generation: another handle, such as a restart, is never stale. | `crates/engine/storage/src/stores/prolly_nodes/publish.rs` |
| `TimerDispatch.remaining` / `expired` / `saturated` | A queued timer preserves the original due tick even at the clock limit. | `crates/foundation/workers/src/pool/deadline.rs` |
| `PieceList.Cbor.encodeBytes` / `decodeBytes_encodeBytes` / `decodeBytes_canonical` / `encodeBytes_injective` / `decodeBytes_refuses_widened` / `decodeBytes_refuses_empty_entry` / `decodeBytes_refuses_over_ceiling` / `decodeBytes_refuses_nonAscii` / `textRead_refuses_nonAscii` / `entryWire_sizes` | A list's own bytes are the only bytes that read as it: the CBOR map the crate writes — five keys, the seven of the spec, the pieces — reads back as the list it was written from, re-writing what it read refuses a number written wider than it needs and refuses a piece of no bytes or one past the cutter's ceiling as `Entry::new` does, and no other bytes read as that list, so one root names one list. A piece's entry is 36, 37, 38 or 40 bytes by how long the piece is, and the empty list is 75. Texts are the bytes Rust writes for them for every ASCII name (`chars_utf8Bytes`), which every round trip here takes its names to be: the reader reads an ASCII text only (`textRead_refuses_nonAscii`), and a list naming a non-ASCII cutter or gear table is read by the crate as UTF-8 and refused by the model (`decodeBytes_refuses_nonAscii`). | `crates/foundation/pieces/src/list.rs`, `crates/foundation/pieces/src/cutter/spec.rs` |
| `PieceList.chars_utf8Bytes` / `ascii_length_utf8ByteSize` | A name's characters, one number each, are the bytes UTF-8 writes for it and are as many as its byte length, for every ASCII name: the model's texts and counts are Rust's DAG-CBOR texts and counts there, and a name outside ASCII is refused by the model, which states nothing about it beyond that. | `crates/foundation/pieces/src/cutter/spec.rs` |
| `PieceList.valid_total_ge_length` / `valid_lengths_fit_the_wire` / `valueId_cut_independent` / `cuts_whole` | A valid list holds at least as many bytes as it has pieces, its lengths fit the thirty-two bits they are written in, and the value id is the digest of the whole value however it was cut: pieces of a value always add up to it. | `crates/foundation/pieces/src/value_id.rs`, `crates/foundation/pieces/src/list.rs` |

Local-link identity (`PincLocalLinkIdentity`) proves that valid messages round
trip with their kind and payload unchanged, the tag determines the accepted
kind, and a legacy-sized proof cannot be accepted as hybrid. Rust anchors:
`crates/database/pinc/src/local_link/proof.rs` `Message::parse`, `Message::body`.

Disconnect isolation (`PincRevocationIsolation`) proves that disconnect,
bounded-gate eviction and explicit reconnect preserve operator revocations,
including both deny/disconnect orderings. Rust anchors:
`crates/database/pinc/src/endpoint.rs` `Node::hang_up`, `Node::connection_checked`.

Explicit admission (`PincExplicitAdmission`) proves that only a supported
application response confirms remote service; elapsed time and an unsupported
version do not. Rust anchor: `crates/database/pinc/src/admission_probe.rs`
`confirm_serving`.

`#print axioms` status checked with Lean 4.18:
- `RollupClaims.replace`, `RollupClaims.preserve`, `RollupClaims.scope`: `[propext]`.

- `CliRootdir.same_destination`, `CliRootdir.external_unchanged`: *(no axioms)*. Relative and absolute spellings of the root agree, and an absolute child keeps its own destination.

- `SelectedRowOwnership.same_result`, `rejected_no_copy`, `moved_no_copy`, `take_first_copies_rejected`: *(no axioms)*; `never_more_copies`: `[propext]`. Filtering first preserves results and avoids copying rejected rows.

Ed25519 + ML-DSA-65 signatures (`HybridSignature`) and ML-DSA key surfaces (`MlDsaKeySurfaces`):

- `HybridSignature.signing_input_is_domain_separated`, `hybrid_encodings_fit`: *(no axioms)*; `valid_hybrid_accepted`, `invalid_ed25519_half_refused`, `invalid_ml_dsa_65_half_refused`, `accepted_requires_both_halves`: `[propext]`. `lean_hybrid_signature_matches_rust` checks both halves of a Rust signature against Lean's signing input for a binary payload, checks the wire lengths and replays all four acceptance cases against the Rust verifier. This is a conformance test, not a proof of the primitives or of the Rust implementation for every input.
- `mlDsaMarkerRoundTrip`, `mlDsaStoredLength`, `ed25519MlDsaMarkerRoundTrip`, `ed25519MlDsaStoredLength`, `mlDsaRemoteBounds`, `ed25519MlDsaRemoteBounds`: `[propext]`; `mlDsaRemoteOversized`, `ed25519MlDsaRemoteOversized`: *(no axioms)*. Keyring markers round-trip and remote signer limits fit the key and signature sizes.
- `Ed25519KeyAdmission.first_bytes_are_one_then_zeros`: *(no axioms)*; `first_refused`, `small_order_refused`, `admit_sound`: `[propext, Quot.sound]`; `accept_needs_admission`, `small_order_accepts_nothing`: `[propext]`. Bytes become an Ed25519 public key only when they are a canonical, non-small-order point, and no signature is accepted for a refused key.

Downsample refresh order (`WindowHeightPrefix`):

- `orderedPair`, `reverse`, `sameBucket`: `[propext]`.
- `closedPrefix`: `[propext, Quot.sound]`.

Node startup after a store rewrite (`MissingStoreRoot`):

- `original` and `untrusted`: no axioms
- `empty`: `[propext]`

Global argument precedence (`GlobalOptionOrder`): The last explicit value wins on either side of a command.
See `crates/entry-points/cli/src/cli.rs`.

- `placement`, `fallback`: *(no axioms)*

View ACP cleanup and action recovery:

- `ViewAcpAbort.commit_keeps`, `abort_cleans_unused`, `abort_keeps_twin`: *(no axioms)*. Transaction aborts undo only registrations no committed view uses; commits retain their registrations.
- `ViewAcpCleanupWait.explicit_returns`: *(no axioms)*; `waiting_is_autocommit`: `[propext]`. An explicit transaction returns rather than waiting on its immutable cleanup snapshot.
- `ViewAcpPreparation.stale_answer_is_rejected`, `reuse_has_current_marker`: `[propext, Quot.sound]`; `ownership_survives_a_skipped_registration`, `ownership_survives_recheck`: *(no axioms)*. Provider answers are tied to their cleanup marker, while owned registrations survive rechecks.
- `ViewActionOutcome.read_failure_requires_transaction`, `absent_record_stays_completed`, `present_record_is_settled`: *(no axioms)*; `failure_requires_presence`: `[propext]`. A failed observation requires a deciding transaction, which never recreates a completed action.
- `ViewActionOutcome.completion_count`: `[propext]`; `completion_status`: `[propext, Quot.sound]`. Recovery reports every completed action.
- `ViewOutcomeVisibility.eventPresenceImpliesCacheRestored`, `nonlandedDoesNotAnnounce`: `[propext]`; `failedReloadDoesNotAnnounce`: *(no axioms)*. Recovery announces only durable state whose live catalog was restored.
- `ViewAcpCleanupGeneration.legacy_is_distinct`, `encoded_token_fits`: `[propext, Quot.sound]`; `encoding_is_injective`: `[propext]`; `allocation_order_is_preserved`: *(no axioms)*. Durable cleanup tokens remain distinct from legacy tokens and preserve engine allocation order.

PostgreSQL parameter types (`PgParameterOid`): An unrecognized declaration cannot become a request for inference.
See `crates/database/pg-compat/src/wire/process.rs`.

- `accepted`, `first_bad`, `later_bad`: *(no axioms)*

HTTP client redirects (`HttpClient.Redirect`):

- `HttpClient.credentials_stay_with_their_origin`, `at_most_limit_plus_one_exchanges`, `shipped_limit`, `same_origin_redirect_keeps_credentials`, `cross_origin_redirect_strips_credentials`: `[propext]`
- `HttpClient.endless_redirects_fail`: `[propext, Quot.sound]`
- `HttpClient.per_hop_defaults_leak`, `shipped_defaults_stay_home`, `host_only_downgrade_leaks`, `host_only_port_leaks`, `shipped_strips_downgrade_and_port`, `unlimited_runs_past_the_limit`, `shipped_stops_at_the_limit`: *(no axioms)*

HTTP body deadline (`HttpClient.BodyDeadline`):

- `HttpClient.BodyDeadline.ends_after_timeout`, `at_most_one_timeout`: `[propext, Quot.sound]`
- `HttpClient.BodyDeadline.deadline_wins_over_a_ready_piece`, `never_waits_past_the_deadline`, `no_timeout_before_the_deadline`, `no_limit_no_timeout`: `[propext]`
- `HttpClient.BodyDeadline.old_reads_after_timeout`, `keep_times_out_twice`, `late_reads_past_the_deadline`, `shipped_times_out_once`: *(no axioms)*

Index union ordering (`OrderedUnion`):

- `noPrefix`, `keepPrefix`: *(no axioms)*
- `swap`: `[propext]`

The Lean model checks the prefix choice and the winner of two ages in either
branch order. It does not model deduplication or group flushing. The TLA+
model and the `branch_order_cannot_choose_the_first_row` scenario cover
those cases.

Scoped retry handoff (`ScopedReturn`): a rejected return dispatches both aborts and cannot commit its stand-in.
See `crates/engine/storage/src/backends/regolith/retry.rs`.

- `retained`, `foreignHandle`, `returned`: *(no axioms)*

Subscription transport (`HttpSseAccept`): Combining Accept fields preserves the search for an explicit positive range.
See `crates/surfaces/http/src/handlers/graphql/query.rs`.

- `regroup`: `[propext]`
- `excluded`, `ordinary`: *(no axioms)*

Keyed worker fallback (`KeySnapshot`):

- `present`: `[propext]`
- `empty`, `shortened`: *(no axioms)*

Relation aggregate predicates (`AggregatePredicate`):

- `AggregatePredicate.wrappers`, `joined`: `[propext, Quot.sound]`
- `AggregatePredicate.error_stays_error`: `[propext]`
- `AggregatePredicate.wrong_dispatch`: *(no axioms)*

GraphQL reply presence (`QueryEnvelope`): A CLI caller receives a real result or errors, never invented data.
See `crates/entry-points/cli/src/commands/client/http_client/types.rs`.

- `missing`, `explicit`, `errors`: *(no axioms)*

Named saves after migration (`MigratedNamedSave`): A patch overrides the migrated value only for supplied fields.
See `crates/engine/query/src/plan/mutation/upsert.rs`.

- `omitted`, `overrideValue`, `discard`: *(no axioms)*

Provider ranking (`ProviderHealth.Ranking`):

- `ProviderHealth.rank_perm`, `rank_keeps_healthy_source_first`, `stale_starts_over`, `forget_keeps_fresh`, `forget_drops_stale`: `[propext]`
- `ProviderHealth.rank_all_healthy`, `next_delay_in_range`: `[propext, Classical.choice, Quot.sound]`

Composite membership order (`MembershipOrder`):

- `all_rows`, `page`: `[propext]`
- `first_page`: *(no axioms)*

Nested aggregate targets (`SubgroupTargets`): Subtotals share visible input without sharing a filter.
See `crates/engine/query/src/plan/groupby/rendering.rs`.

- `selected`: `[propext]`
- `partition`: `[propext, Quot.sound]`

DAG fetch arbitration (`Arbitration`, 48 theorems):

- `table_shape`, `table_is_floor` (by `decide +kernel`), `table_decreasing`, `table_wraps`, `weight_le_one`, `weight_first_ms`, `packed_word_fits`, `ppm_fits_value`, `troll_product_fits`, `expected_useful_fits`, `timestamp_lasts`, `tie_bucket_le_backoff_floor`, `useful_floor_is_one_64th`, `occupancy_half_life_ticks`, `lex_keeps_due_order`, `bucket_order_any_score`, `same_score_keeps_due_order`: *(no axioms)*
- `div_mono`, `record_first`, `expected_useful_le`: `[propext]`
- `keep_mono`, `div_add_le`, `share_le`, `share_ge`, `troll_full`, `sum_shift`, `dither_mean`, `decay_step`, `decay_geometric`, `weight_full_after_silence`, `weight_zero_gap`, `bucket_keeps_order`, `inversion_within_quantum`, `rearmed_root_goes_behind`, `bucket_apart_keeps_order`, `inversion_within_bucket`: `[propext, Quot.sound]`
- `roll_between_up`, `roll_between_down`, `roll_le_bound`, `troll_between_up`, `troll_between_down`, `troll_le_bound`, `troll_decay_up`, `troll_decay_down`, `iter_stays_below`, `iter_monotone_up`, `decay_step_up`, `decay_step_down`: `[propext, Classical.choice, Quot.sound]`

Retained datastore views (`ViewRefusal`):

- `refusal`, `released`: *(no axioms)*

Collection cache (`CollectionCacheLayers`):

- `add_view`, `remove_view`, `fold_view`, `populate_view`, `add_recent_bounded`, `add_recent_names_nodup`: `[propext, Quot.sound]`
- `remove_recent_names_nodup`, `names_nodup`: `[propext]`
- `len_eq_names_length`: *(no axioms)*

Table creation from a query (`PgCreateTableSource`): Reject a source query before column checks or table creation.
See `crates/database/pg-compat/src/bridge/ddl.rs`.

- `denied`: *(no axioms)*
- `created`: `[propext]`

Worker auto sizing (`WorkerAutoCount`):

- `never_zero`, `within_usable`, `at_most_performance`, `efficiency_absorbs`, `performance_gives_rest`, `no_performance`: `[propext]`

Patched self-relations (`PatchedSelfLink`): `patch` and `many` depend only on `propext`,
`sibling` uses no axioms and `duplicate` uses `propext` and `Quot.sound`.
A local link reads the patched opposite. A sibling keeps its own definition, and only
a singular opposite on a primary link calls for uniqueness.

Postgres JSONB results (`PgJsonbResult`):

- `round_trip`, `sql_null`, `wrong_codec`: `[propext]`
- `native`: no axioms

Transaction admission (`TxnAdmission.Key`): every theorem depends on no axioms.

Worker sleep deadlines (`SleepTicks`):

- `covers`, `first`: `[propext, Quot.sound]`
- `bounded`: `[propext, Classical.choice, Quot.sound]`

Peer key loading (`PeerKeyLoad`):

- `start_key_is_used`, `start_key_leaves_store`, `plain_after_start_key`: *(no axioms)*
- `lost_seed_is_refused`: `[Quot.sound]`
- `keyring_start_records_the_pair`, `recorded_pair_is_used`, `keyring_restart_keeps_the_pair`: `[propext, Quot.sound]`

Numeric CRDT codes (`CTypeByte`):

- `keep`, `refuse`, `noAlias`: *(no axioms)*

Hybrid pinc identity (`PincHybridIdentity`):

- `same_seeds_same_identity`, `independent_ml_dsa_seed_is_kept`: *(no axioms)*
- `hybrid_node_id_encoding`, `legacy_node_id_encoding`, `missing_hybrid_public_key_is_refused`, `mismatched_hybrid_public_key_is_refused`, `mismatched_legacy_public_key_is_refused`, `different_ml_dsa_seed_different_identity`: `[propext]`
- `mismatch_is_checked_before_length`, `invalid_ed25519_half_is_refused`, `invalid_ml_dsa_65_half_is_refused`, `legacy_origin_without_key_still_verifies`: `[propext, Quot.sound]`

Local-link identity (`PincLocalLinkIdentity`): `roundtrip` and
`accepted_kind_is_the_tag` use `[propext]`; `legacy_length_is_not_a_hybrid_proof`
uses no axioms.

Disconnect isolation (`PincRevocationIsolation`): both `*_stays_barred`
theorems use `[propext]`; both `*_preserves_revocations` theorems use no axioms.

Explicit admission (`PincExplicitAdmission`): `confirmation_requires_response`
uses `[propext]`; the other two theorems use no axioms.

Explain plan shape (`ExplainPlanShape`):

- `keep_wrapper`, `scan_reachable`, `ignore_attribute`: `[propext]`.

Explain prediction (`ExplainPrediction`):
- `rows_bounded`, `doc_fetches_match_rows`, `scan_uses_plan_rows`, `index_uses_index_rows`: *(no axioms)*
- `rows_covered_by_field_fetches`: `[propext]`

First collection selector (`CollectionDeleteSelector`): A later query parameter cannot replace the first value.
See `crates/surfaces/http/src/handlers/collections.rs`.

- `found`, `unrelated`, `stable`: `[propext]`

Piece list (`PieceList`):

- `Cbor.decodeBytes_canonical`, `Cbor.entryWire_sizes`, `neg_decode_reads_empty_entry`: `[propext]`
- `Cbor.decodeBytes_encodeBytes`, `Cbor.encodeBytes_injective`: `[propext, Quot.sound]`
- `Cbor.empty_list_length`, `Cbor.decodeBytes_refuses_empty_entry`, `Cbor.decodeBytes_refuses_over_ceiling`, `Cbor.decodeBytes_refuses_widened`, `Cbor.decodeBytes_refuses_nonAscii`, `Cbor.textRead_refuses_nonAscii`: *(no axioms)*
- `readString_bytes`, `readSpec_bytes`, `chars_utf8Bytes`, `ascii_length_utf8ByteSize`, `decode_trailing`, `locate_absolute`, `valid_total_ge_length`, `valid_lengths_fit_the_wire`: `[propext, Quot.sound]`
- `decode_encode`, `spec_survives_decode`, `encode_injective`, `decode_refuses_empty_entry`, `decode_refuses_over_ceiling`, `locate_iff`, `locate_inside`, `region_some_iff`, `region_first_le_last`, `region_inside`, `root_commits`: `[propext, Classical.choice, Quot.sound]`
- `neg_constant_digest_collides`, `cuts_whole`: `[propext]`
- `valueId_cut_independent`: *(no axioms)*

Optional float lists (`OptionalList`):

- `present`, `missing`: *(no axioms)*
- `reject`: `[propext, Quot.sound]`

Retry ladder (`RetrySchedule.Ladder`):

- `RetrySchedule.new_keeps`, `new_valid`, `new_accepts_valid`: `[propext, Quot.sound]`
- `RetrySchedule.cap_mem`, `cap_positive`: `[propext]`
- `RetrySchedule.cap_follows_ladder`, `cap_repeats_last`: `[propext, Quot.sound]`
- `RetrySchedule.default_accepted`: `[propext, Quot.sound]`

Retry clock after a delivery (`RetrySchedule.Delivery`):

- `RetrySchedule.restart_rung_le_one`, `restart_never_later`, `restart_within_first_rung`, `restart_respects_backpressure`: `[propext, Quot.sound]`
- `RetrySchedule.bump_climbs`: *(no axioms)*

Convergence:

- `lwwState_merge_assoc`: `[propext]`
- `word64Add_assoc`: `[propext, Quot.sound]`
- `word64Add_not_idempotent`: `[Lean.ofReduceBool]`
- `composite_merge_assoc`: `[propext]`
- `reconciled_merge_ge_committed`: `[propext, Quot.sound]`
- `unreconciled_merge_can_clobber`: *(no axioms)*

Nullable PostgreSQL pages (`SqlPageBounds`): A missing cap and a missing skip are independent. Zero still requests an empty page.
See `crates/database/pg-compat/src/bridge/dml.rs`.

- `suffix`: *(no axioms)*
- `prefixRows`, `allRows`, `zeroRows`: `[propext]`

Generic `CrdtField` core:

- `CrdtField.swap`: *(no axioms)*
- `CrdtField.two_converge`: *(no axioms)*
- `CrdtField.three_converge`: *(no axioms)*
- `CrdtField.dup_absorb`: *(no axioms)*
- `CrdtField.nonidem_has_dup_witness`: `[propext, Classical.choice, Quot.sound]`

Field instantiations:

- `CounterReconcile.counterCM`: `[propext]`
- `CounterReconcile.counter_not_idempotent`: `[propext, Quot.sound]`
- `CounterReconcile.counter_two_converge`: `[propext]`
- `CounterReconcile.counter_three_converge`: `[propext]`
- `PriorityReconcile.lwwCM`: `[propext, Classical.choice, Quot.sound]`
- `PriorityReconcile.lww_idempotent`: `[propext, Classical.choice, Quot.sound]`
- `PriorityReconcile.lww_dup_safe`: `[propext, Classical.choice, Quot.sound]`
- `PriorityReconcile.lww_two_converge`: `[propext, Classical.choice, Quot.sound]`
- `PriorityReconcile.lww_three_converge`: `[propext, Classical.choice, Quot.sound]`
- `MixedField.mixedCM`: `[propext, Classical.choice, Quot.sound]`
- `MixedField.mixed_two_converge`: `[propext, Classical.choice, Quot.sound]`
- `MixedField.mixed_three_converge`: `[propext, Classical.choice, Quot.sound]`
- `MixedField.mixed_not_idempotent`: `[propext, Classical.choice, Quot.sound]`
- `MixedField.mixed_lww_component_dup_safe`: `[propext, Classical.choice, Quot.sound]`
- `DocumentMaterialization.active_age_after_delete_keeps_deleted`: *(no axioms)*
- `DocumentMaterialization.delete_active_age_converge`: *(no axioms)*
- `PurgeFulltext.purge_live`, `PurgeFulltext.purge_deleted`, `PurgeFulltext.purge_legacy`: `[propext]`
- `PurgeFulltext.purge_marked`, `PurgeFulltext.purge_again`, `PurgeFulltext.double_removal`: *(no axioms)*
- `DiskAnnCodes.get_returns_inserted`: `[propext, Quot.sound]`
- `DiskAnnCodes.get_in_bounds`: `[propext, Quot.sound]`
- `DiskAnnCodes.insert_refuses_other_length`: `[propext]`
- `DiskAnnCodesOnly.fill_keeps_a_stored_copy`: `[propext]`
- `DiskAnnCodesOnly.fill_leaves_a_tombstone`: `[propext]`
- `DiskAnnCodesOnly.reconstructed_equals_kept`: `[propext]`
- `DiskAnnCodesOnly.training_drop_preserves_reads`: `[propext]`
- `DiskAnnCodesOnly.reconstructed_vector_is_prepared`: `[propext, Quot.sound]`
- `DiskAnnCodesOnly.updated_document_ranks_by_the_new_vector`: `[propext]`
- `DiskAnnCodesOnly.cleared_document_is_a_tombstone`: `[propext]`
- `DiskAnnCodesOnly.kept_copy_ignores_the_document`: `[propext]`
- `DiskAnnCodesOnly.fill_idempotent`: `[propext, Quot.sound]`
- `DiskAnnCodesOnly.rebuilds_from_the_document`: *(no axioms)*
- `VectorMemoryBudget.replace_within_limit`: `[propext, Quot.sound]`
- `VectorMemoryBudget.replace_conserves`: *(no axioms)*
- `VectorDropPending.page_is_ordered_prefix`, `page_within_cap`, `runs_delete_only_selected_positions`, `sparse_page_work_within_cap`: `[propext, Quot.sound]`
- `TimerDispatch.remaining`, `TimerDispatch.expired`: `[propext]`; `TimerDispatch.saturated`: *(no axioms)*.
- `JsonCursorBoundary.resume`, `JsonCursorBoundary.backwards`: `[propext]`
- `StoreCompactionSlices.tile_exactly_once`, `merge_neighbours_exactly_once`, `splice_ascending`: `[propext, Quot.sound]`
- `StoreCompactionSlices.halving_ascending`: `[propext, Quot.sound]`
- `StoreCompactionSlices.ascending_of_sublist`: *(no axioms)*
- `Float32Range.same_rows`: `[propext, Classical.choice, Quot.sound]`; `Float32Range.strict_loses`: `[propext]`
- `FloatJsonBoundary.signed_range`, `FloatJsonBoundary.outside_range`: `[propext, Quot.sound]`
- `FloatJsonBoundary.exact_boundary`, `FloatJsonBoundary.saturating_boundary_loses_value`: `[propext]`
- `FloatJsonBoundary.signed_zero`, `FloatJsonBoundary.casting_zero_loses_sign`: *(no axioms)*
- `GroupedSumJsonBoundary.signed_range`, `GroupedSumJsonBoundary.outside_range`, `GroupedSumJsonBoundary.upper_boundary`: `[propext, Quot.sound]`
- `GroupedSumJsonBoundary.observed_float_stays_float`, `GroupedSumJsonBoundary.sagax_whole_ignores_observed_float`, `GroupedSumJsonBoundary.observed_positive_zero_tokens`, `GroupedSumJsonBoundary.rounded_int_max_stays_signed`: *(no axioms)*
- `GroupedSumJsonBoundary.inclusive_upper_bound_loses_value`, `GroupedSumJsonBoundary.omitting_lower_bound_loses_value`, `GroupedSumJsonBoundary.ignoring_observed_float_loses_volcano_spelling`, `GroupedSumJsonBoundary.ignoring_source_kind_loses_signed_max`: *(no axioms)*

`nonidem_has_dup_witness` is the generic core's only classical lemma (it pulls in
`Classical.choice` via `Classical.byContradiction`), and it is the trivial
existential dual of the `Idempotent` definition — it is NOT consumed by any field
convergence or dedup result. The counter results (`counterCM`,
`counter_not_idempotent`, `counter_*_converge`) are fully constructive
(`Classical.choice`-free). The LWW results also depend on `Classical.choice`, but
independently: it enters through the `lwwMerge` case analysis, not through
`nonidem_has_dup_witness`. The mixed-field product inherits that same footprint
from its LWW component.

`Classical.choice`, `propext`, and `Quot.sound` are the three built-in axioms of
Lean 4's core logic, not project-defined axioms. No theorem uses `sorry` or any
custom (project-defined) axiom. Float32/Float64 counter laws are not claimed here
because IEEE-754 addition is not generally associative.

### PNCounter representation decision (#1051)

Rust models PNCounter as the existing signed-delta counter with decrement enabled,
not as separately stored positive and negative components. A product PN history
refines to this representation by mapping increments to positive `Int` deltas and
decrements to negative deltas. `CounterReconcile.counterCM` is therefore the
authoritative algebra, `singleStore_pncounter_converges` covers the negative-delta
case, and `TwoStoreCounter.tla` already covers the shared exactly-once concurrency
obligation. A separate PN algebra or TLA+ model would not correspond to additional
Rust state or behavior.

## Adding a new CRDT field

This PR is the reference template. A new field with a distinct merge algebra
follows the same recipe — the canonical exemplars are the counter
(op-based, `DefraConvergence/CounterReconcile.lean`), LWW (state-based,
`DefraConvergence/PriorityReconcile.lean`), and the first follow-up product
instance (`DefraConvergence/MixedField.lean`):

1. **Define your merge and prove its two laws.** Implement the field's binary
   merge and prove it commutative + associative, then package it:
   `def fooCM : CrdtField.CommMerge V := { merge := …, comm := …, assoc := … }`.
2. **Settle the idempotence axis.** A state-based join (componentwise / lexicographic
   max — like LWW) is idempotent: prove `CrdtField.Idempotent fooCM` and inherit
   `dup_absorb` (re-delivery safe, NO dedup). An op-based field (delta accumulation —
   like the counter) is NOT idempotent: prove `¬ CrdtField.Idempotent fooCM`, which
   makes the per-delta dedup obligation explicit (discharged upstream by the
   merged-set / `is_merged` guard).
3. **Derive convergence by instantiation only.** Get `foo_two_converge` from
   `CrdtField.two_converge fooCM` and `foo_three_converge` from
   `CrdtField.three_converge fooCM`. Both fields expose the IDENTICAL convergence
   set — no field-specific reasoning in these theorems. ("Implement `CommMerge`,
   plug in, inherit the same named theorems" is the copyable invariant.)
4. **Concurrency axis (TLA+).** Copy `proofs/tla/TwoStoreCounter.tla`'s structure:
   one `CONSTANT` knob per hazard, so each interleaving hazard is toggled
   independently and shown RED/GREEN.
5. **Behavioral conformance leg.** If the field is numeric/counter-like, reuse
   `run_counter_storm` (`proofs/tests/support.rs`) — its exact-sum oracle is the
   behavioral template for the COUNTER FAMILY. For a non-numeric field
   (LWW/composite/object) reuse only its connect/replicate/seed/round scaffolding
   and supply the field's own convergence predicate (a last-writer-wins assertion,
   componentwise equality, etc.) in place of the numeric exact-sum oracle.
6. **Code plug-point.** The new field's local-write handling plugs into
   `crates/database/db/src/write/autocommit/helpers.rs` — `apply_local_counter_deltas`
   (update path) and `init_counter_stores_on_create` (create path) are the counter
   exemplars — reached through the single `write_local_update` / `write_local_create`
   chokepoint that ALL local-write mutators (auto-commit, batch, explicit-txn) call.
   Add the field-CRDT logic THERE (the shared chokepoint), NOT in the individual
   per-mutator files, so the single-store invariant stays enforced by construction.

`DefraConvergence/PriorityReconcile.lean` proves the invariant behind the
same-doc convergence bug this project found and fixed: a field's priority lives
in two stores (the headstore, advanced by local writes *and* merges; the
datastore LWW view, advanced only by merges). `reconciled_merge_ge_committed`
shows that re-seeding the view to the committed priority before merging
guarantees no delta can drop the field below its committed priority (no clobber);
`unreconciled_merge_can_clobber` is the constructive witness that, without the
reconcile, the bug is reachable — the live repro, encoded in Lean. The fix lives
| `ParkedHeadHints.per_origin_bounded`, `total_bounded`, `bytes_bounded`, `duplicate_not_parked`, `expired_not_replayed`, `oversized_refused`, `take_origin_only`, `oversized_outcome`, `duplicate_outcome`, `inserted_outcome` | Relayed head hints parked for an unroutable origin stay within their per-origin, total and byte bounds, never park a duplicate, expire without replay, report oversized, duplicate and inserted outcomes explicitly, and replay removes only the connecting origin. | `crates/database/p2p/src/sync/coordinator/parked_hints.rs` |
in `crates/database/db/src/merge/merge_handler/field_state.rs` (`reseed_from_document`).
