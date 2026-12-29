# `defra.pg_compat.update_targets`: A SET list assigns each field once

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::update_targets::a_repeated_assignment_leaves_the_batch_untouched"]

`UPDATE` and `INSERT ... ON CONFLICT ... DO UPDATE` reject a repeated target within one `SET` list on Describe and execution. The error is SQLSTATE `42601`, `multiple assignments to same column "<field>"`. It applies even when the assignments are separated, the second spelling is quoted, no row matches, or an earlier `VALUES` row could be inserted. No row is inserted or changed.

Field names use exact Defra spelling. `quantity` and `"quantity"` name the same field; `quantity` and `Quantity` can be assigned independently. A column in the `INSERT` target list can also appear once in the conflict `SET` list.
