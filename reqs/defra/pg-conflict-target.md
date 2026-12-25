# `defra.pg_compat.upsert.conflict_target`: A conflict update uses its entire target

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::conflict_target::a_partial_conflict_target_leaves_existing_rows_unchanged", "bridge::tests::upsert_rejects_conflict_column_missing_from_insert", "bridge::tests::upsert_do_update_requires_column_target", "bridge::tests::upsert_filters_check_and_update_by_every_conflict_column", "bridge::tests::upsert_do_nothing_without_target_stays_on_insert_path", "bridge::tests::upsert_do_nothing_rejects_named_constraint", "bridge::tests::upsert_rejects_conditional_update_instead_of_ignoring_predicate"]

For each row of a PostgreSQL `INSERT ... ON CONFLICT ... DO UPDATE`, the bridge requires a nonempty column target. Every target column must be in the insert list and have a supplied value. If any key component is SQL `NULL`, the row inserts without a lookup or update. Otherwise the existence check and the update both use the complete predicate in target order. Both use the same field types as the insert: for a text column, the numeric literal `22` matches the string `"22"`. Rows matching only part of the target stay unchanged. DefraDB does not infer a value from a default or look up a named constraint.

An unsupported target returns SQLSTATE `42601` before either operation. After `unsupported SQL: ` the message is `ON CONFLICT DO UPDATE requires a column conflict target` or “ON CONFLICT column `b` is not in the INSERT column list”, with `b` replaced by the first unresolved column. A row of the wrong width fails before target resolution. Existing rows are unchanged. `DO NOTHING` is not a conflict update.

Targetless `DO NOTHING` remains an ordinary insert. A named constraint is not a column target: `ON CONFLICT ON CONSTRAINT k DO NOTHING` fails with `42601`, `unsupported SQL: ON CONFLICT DO NOTHING requires a column conflict target`. A conditional update fails with `42601`, `unsupported SQL: ON CONFLICT DO UPDATE WHERE is not supported`, instead of updating rows without applying its condition.

The listener scenario `pg_compat::conflict_target::upsert_values_batch_is_atomic` under `defra.pg_compat.upsert.values_batch` checks both refusals and reads back the results for `NULL` keys.
