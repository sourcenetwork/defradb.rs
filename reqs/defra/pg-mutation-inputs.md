# `defra.pg_compat.mutation_inputs`: A mutation must not discard another table

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::mutation_inputs::refused_mutations_leave_the_target_unchanged", "bridge::tests::mutations_require_one_input"]

The Postgres listener refuses `UPDATE ... FROM`, `DELETE ... USING`, a joined target, extra `DELETE` tables or more than one `DELETE FROM` input. Both Describe and execution return SQLSTATE `42601`, `unsupported SQL: UPDATE and DELETE require a single table`, even without `RETURNING` and even when the predicate mentions only the target. No row changes, whether the other table is empty or has matches. Ordinary single-table updates and deletes still apply their predicates.
