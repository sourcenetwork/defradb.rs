# `defra.pg_compat.upsert.conflict_target`: A conflict update uses its entire target

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::conflict_target::a_partial_conflict_target_leaves_existing_rows_unchanged", "bridge::tests::upsert_rejects_conflict_column_missing_from_insert", "bridge::tests::upsert_do_update_requires_column_target", "bridge::tests::upsert_filters_check_and_update_by_every_conflict_column", "bridge::tests::upsert_do_nothing_without_target_stays_on_insert_path"]

For a single-row PostgreSQL `INSERT ... ON CONFLICT ... DO UPDATE`, the bridge requires a nonempty column target. Every target column must be in the insert list and have a supplied value. The existence check and the update both use the complete predicate in target order. Both use the same field types as the insert: for a text column, the numeric literal `22` matches the string `"22"`. Rows matching only part of the target stay unchanged. DefraDB does not infer a value from a default or look up a named constraint.

An unsupported target returns SQLSTATE `42601` before either operation. After `unsupported SQL: ` the message is `ON CONFLICT DO UPDATE requires a column conflict target`, “ON CONFLICT column `b` is not in the INSERT column list”, or “ON CONFLICT column `b` has no INSERT value”, with `b` replaced by the first unresolved column. Existing rows are unchanged. `DO NOTHING` is not a conflict update.
