# `defra.pg_compat.counter_assignments`: SQL SET cannot increment a counter

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::counter_assignments::setting_a_counter_cannot_increment_it"]

`UPDATE ... SET` and `INSERT ... ON CONFLICT ... DO UPDATE SET` assign absolute values. Assigning a `pcounter` or `pncounter` field fails before any mutation with SQLSTATE `0A000` and `cannot assign to counter column "<field>"`. The entire statement is refused, including other assignments and earlier input rows. Neither `RETURNING` nor a parameter changes that result.

`INSERT` may still initialize a counter, and a counter can appear in a filter. Setting an ordinary integer register to `3` twice leaves `3`. Native GraphQL counter increments are unchanged.

An explicit transaction checks the field visible at `BEGIN`. If another client replaces `Scores.points` with an ordinary integer register, `UPDATE Scores SET points = 3` still reports the counter error in the original transaction. After rollback, the same statement sets the new field to `3`.
