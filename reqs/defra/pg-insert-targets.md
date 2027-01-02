# `defra.pg_compat.insert_targets`: An INSERT names each target column once

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::conflict_target::upsert_values_batch_is_atomic", "bridge::tests::repeated_targets_fail_on_describe_and_execute"]

Both `Describe` and execution reject an `INSERT` that targets the same field twice with SQLSTATE `42701` and `column "<field>" specified more than once`. Quoting the same field name does not make it another target. Neither a second `VALUES` row nor `ON CONFLICT` permits the repetition. No row is inserted or changed. Distinct columns can receive identical values.
