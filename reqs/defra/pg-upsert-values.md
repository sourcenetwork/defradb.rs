# `defra.pg_compat.upsert.values`: Every VALUES row participates in an upsert

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::upsert_values::upsert_handles_every_values_row_and_rolls_back_the_statement_atomically", "bridge::tests::upsert_puts_every_values_row_in_one_mutation"]

An `INSERT ... VALUES ... ON CONFLICT (columns) DO UPDATE` statement applies every VALUES row, in order, using the conflict predicates formed from that row's own values. Existing rows are updated and absent rows are inserted, and the `INSERT 0 <count>` command tag counts every row changed.

All VALUES rows execute in one statement and one transaction boundary. If a later row fails, no row from that statement remains changed. This holds inside an explicit transaction as well: rolling the failed statement back to its savepoint leaves earlier transaction work intact, and a following `COMMIT` succeeds without committing any change from the failed statement.
