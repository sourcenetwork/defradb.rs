# `defra.pg_compat.cascade.parents`: Cascades follow every deleted parent

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::cascade::deleting_two_parents_removes_both_families", "pg_compat::cascade::a_cyclic_cascade_preserves_the_requested_delete", "pg_compat::cascade::a_cascade_does_not_follow_a_reference_of_a_dropped_table", "pg_compat::cascade::composite_cascades_do_not_install_partial_references", "pg_compat::cascade::a_json_object_key_refuses_the_delete", "pg_compat::prepared::delete_refuses_unrepresentable_integer_filters", "pg_compat::catalog::plus::prepared_plus_follows_the_column", "bridge::tests::delete_integer_filters_never_round_to_float", "handler::cascade::tests::every_distinct_non_null_parent_key_is_followed", "wire::cascade_commit_conflict_is_reported_without_retry", "wire::a_cascade_whose_child_delete_fails_fails_the_statement_and_rolls_it_back", "wire::a_failed_cascade_aborts_or_keeps_open_the_transaction_it_runs_in"]

A PostgreSQL `DELETE` removes the children of every matching parent through each `ON DELETE CASCADE` reference, even when filtering on another column. The rule repeats for all matching children. Numeric keys remain numbers. See `defra.pg_compat.cascade.walk` for traversal, `RETURNING` and transaction rules.

With or without a cascade, a `DELETE` filter cannot round an integer literal to a floating-point value. Integers outside the range from −9223372036854775808 through 18446744073709551615 fail with `42601`, `unsupported SQL: DELETE filter integer out of range`.

Unary `+` and `-` signs fold before range checking, even across parentheses. Each pair of minus signs cancels. For example, `DELETE FROM Contacts WHERE n = (- -50)` deletes only rows with `n = 50`.

A multi-column cascade cannot be applied as a single-column reference. `CREATE TABLE` and `ALTER TABLE` reject it with `42601` and `unsupported SQL: ON DELETE CASCADE requires a single-column foreign key`. A referenced array or object stops discovery with `0A000` and `ON DELETE CASCADE requires a scalar key in <table>.<column>`.
