# `defra.pg_compat.portal.bind`: A second Bind cannot replace a named portal

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::portal_bind::named_portals_require_close_before_reuse", "wire::connection::tests::duplicate_bind_keeps_the_original_portal_and_tally"]
- **Scope:** "Testo checks listener responses and recovery. It cannot inspect the store and paging counter before Sync removes them. The native test in crates/database/pg-compat/src/wire/connection.rs covers that interval."

A second `Bind` to an existing named portal reports `42P03` (`portal "name" already exists`) without replacing the portal or its count. It sends no second `BindComplete` and the server ignores later work until `Sync`. Explicitly closing that portal frees the name. Binding the unnamed portal again still replaces its result.

# `defra.pg_compat.portal.names`: Every nonempty portal name selects a distinct portal

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::portal_names::named_and_unnamed_portals_are_independent", "pg_compat::conflict_target::paging::paging_limits_refuse_before_execution_and_release_slots"]

`POSTGRESQL_DEFAULT_NAME` is a valid named portal, not an alias for the unnamed portal. Binding either one leaves the other intact. `Describe`, `Execute` and `Close` select only the requested portal. As with other named portals, a suspended result for the literal name can resume and counts toward the paging limit.

# `defra.pg_compat.upsert.values_batch`: An upsert validates and applies every input row

- **Parents:** ["defra"]
- **Scope:** "The PostgreSQL Testo listener uses the default node configuration and an anonymous login. Node access control is off, so it cannot provoke a permission denial (`42501`). Clients also cannot force a conflict at commit (`40001`). `crates/database/pg-compat/tests/wire.rs::failed_upsert_batch_never_commits_its_prefix` injects both failures behind a real PostgreSQL listener and checks the wire replies. `crates/database/db/tests/write/batch_retry.rs::atomic_executor_rechecks_and_sees_its_own_writes_after_a_commit_conflict` injects a competing insert at the store boundary."
- **Scenarios:** ["pg_compat::conflict_target::upsert_values_batch_is_atomic", "pg_compat::conflict_target::paging::paged_returning_counts_every_affected_row", "pg_compat::conflict_target::paging::paging_limits_refuse_before_execution_and_release_slots", "bridge::tests::upsert_validates_every_row_before_execution", "bridge::tests::upsert_translates_every_values_row_in_order", "bridge::tests::targetless_do_nothing_on_distinct_keys_stays_an_insert", "wire::failed_upsert_batch_never_commits_its_prefix", "wire::resumed_upsert_counts_all_returned_rows_in_each_portal", "wire::delete_returning_survives_collection_removal_after_dispatch"]

`INSERT ... ON CONFLICT` checks the width of each `VALUES` row before applying any row. A mismatch returns SQLSTATE `42601` with `unsupported SQL: VALUES row has N values but M columns specified`. A later invalid row does not insert the first row. For a column target each row checks its own values in order, seeing earlier rows of the same statement. A match updates that row or skips it for `DO NOTHING`. Unrelated rows do not suppress targetless inserts.

A targeted upsert uses one transaction for the check, mutation and result encoding, even for a single row. The command reports `INSERT 0 N` for the number inserted or updated, excluding skipped rows. `RETURNING` reports each change in input order. Unlike PostgreSQL's `21000` error, DefraDB processes repeated keys sequentially: if the first row inserts and the second updates that same key, both versions are returned, the count is two, and only the updated row remains.

A conflict key with any SQL `NULL` component is distinct, even from another key with the same null component. The text `'null'` remains a regular key. A signed number in a text column keeps the sign of its numeric value: `-22` compares and stores as `"-22"`, `+22` as `"22"` (as a numeric predicate, matching `'22'` rather than `'+22'`), and `22` matches `22` in a numeric column. A quoted `'+22'` keeps its sign. Explicit `RETURNING _docID` returns the IDs of the affected documents.

On a named portal, paged `INSERT`, `UPDATE` and `DELETE` with `RETURNING` count every affected row in the final command tag, even when the last page is empty. Resume before `Sync`. Only the empty wire name refers to the unnamed portal: it uses no paging slot and a second `Execute` without rebinding fails with `26000`. A connection can suspend 128 named portals, each with a name of at most 1024 bytes. Starting another paged execution beyond either limit fails before execution with `54000`, `portal paging limit exceeded`. Existing portals can resume at capacity. Finishing or closing a portal releases its count; `Sync` releases all counts.

A finished named portal returns `NoData` even when all suspension slots are occupied. A missing portal returns `26000` even if its name exceeds the paging limit.

An aborted transaction rejects a suspended portal's next `Execute` with `25P02` before sending any more rows. Ending the transaction closes every portal even without `Sync`. Outside `BEGIN`, a successful or failed Simple Query that returns to idle also closes the implicit pipeline's portals and releases their slots. An `Execute` using an old name after either kind of transaction end returns `26000`, never a row or completion tag from the ended transaction.

`DELETE` resolves the `RETURNING` schema before any child delete. Removing the collection after dispatch cannot replace the returned rows and command tag with a missing-relation error.

Outside `BEGIN`, a commit conflict retries the whole targeted statement, including its lookups. Only the committed attempt supplies `RETURNING` rows and the command tag. Inside `BEGIN` the statement uses the caller's transaction without retrying it.

A targeted upsert reports SQLSTATE `40001` for a transaction conflict, including exhausted retries, and `42501` for a permission denial during a lookup, mutation or retry authorization. A failure outside the attempt takes precedence over an earlier attempt's error.

A failed lookup, mutation or result encoding does not commit a batch prefix. In an explicit transaction a failed upsert leaves the block aborted. Subsequent ordinary SQL returns `25P02` (`current transaction is aborted, commands ignored until end of transaction block`), and `COMMIT` ends it as `ROLLBACK`.

A batch runs under the same session identity as its statements. If the session stops during an implicit batch or commit fails, no unfinished transaction is left open. After a failed `COMMIT`, the session can execute a new statement without another `ROLLBACK`.

An invalid quoted integer in `DO UPDATE SET` fails translation with `42601` before either row runs. Inside `BEGIN` this also aborts the transaction. Separately, `wire::failed_upsert_batch_never_commits_its_prefix` checks that an execution failure after staging the first row commits no prefix.
