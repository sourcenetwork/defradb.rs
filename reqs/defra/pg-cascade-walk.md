# `defra.pg_compat.cascade.walk`: A cyclic cascade visits each predicate once

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::cascade::a_cyclic_cascade_preserves_the_requested_delete", "pg_compat::cascade::a_cascade_follows_only_the_requested_rows", "pg_compat::cascade::a_cascade_does_not_follow_a_reference_of_a_dropped_table", "handler::cascade::tests::shared_predicates_run_once_but_distinct_keys_survive", "wire::cascade_commit_conflict_is_reported_without_retry", "wire::a_cascade_whose_child_delete_fails_fails_the_statement_and_rolls_it_back", "wire::a_failed_cascade_aborts_or_keeps_open_the_transaction_it_runs_in"]

A PostgreSQL `DELETE` following `ON DELETE CASCADE` visits each distinct table, column and key combination at most once per statement. A self-reference, a cycle between tables, or a shared descendant does not restart the walk. Two different keys in one column remain different visits. The result count and `RETURNING` rows describe the original delete, not the descendants. A later statement starts its own walk.

The walk starts with exactly the rows selected by the `DELETE`, including `_docID`, compound conditions, `!=` and `IN`. Omitting `WHERE` selects all parents. Quotes, backslashes and line breaks in a text key are part of the key.

When two paths match overlapping sets of rows, the walk follows every distinct non-null referenced key from those rows, not just the first key on each path. A null key does not match the text `null`. A predicate that matches no parent has no descendants: deleting a missing parent returns `DELETE 0` and preserves any orphan referencing that key.

Discovery, the root delete and all child deletes use one transaction. A parent committed after discovery cannot be added to the root delete without its children being planned. In autocommit the whole statement commits together or rolls back, including any earlier child deletes.

If an autocommit cascade encounters a write conflict at commit, it returns `XX000` with `transaction conflict: <detail>` without retrying. Any retry must run the entire statement again, including discovery. Retrying only one delete could use a different set of parents from the plan.

A discovery error returns `XX000` with the query error before deleting any rows. A child deletion error stops the walk and returns `XX000` with `CASCADE delete on <table> failed after the root DELETE succeeded: <error>`. Success here means the root was staged, not committed.

In an explicit transaction, an error during discovery or the root `DELETE` aborts the block (`ReadyForQuery` status `E`), as does a failed upsert batch. Only a child deletion error leaves earlier deletions staged and the transaction usable. In that case, unlike PostgreSQL, the listener reports `T` (in transaction). The caller can inspect the staged deletions, issue `ROLLBACK` to undo them, or persist them with `COMMIT`.
