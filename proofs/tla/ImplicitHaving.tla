--------------------------- MODULE ImplicitHaving ---------------------------
\* A client asks for aggregates over one table with no grouping columns.
\* Even an empty input has one count. Only a true HAVING can keep that row.
\* Filtering it must not erase column names or types, or turn zero into no group.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs
\* `translate_query`
\* Rust: crates/database/pg-compat/src/bridge/aggregate.rs
\* `translate_aggregate`, `projection_aggregate`, `translate_having`
\* Rust: crates/database/pg-compat/src/bridge/mod.rs
\* `SqlStatement`
\* Rust: crates/database/pg-compat/src/handler/execute.rs
\* `execute_sql`
\* Rust: crates/database/pg-compat/src/handler/query_aggregate.rs
\* `handle_aggregate`, `encode_aggregate_response`, `HavingValues`, `aggregate_value`, `evaluate_having`
EXTENDS Naturals                                                  \* Model counts and thresholds with small numbers.
CONSTANT Fault                                                    \* A red configuration breaks one step at a time.
VARIABLES phase, input, wanted, mode, n, fields, rows              \* Start with a table, then compute and encode one group.
vars == <<phase, input, wanted, mode, n, fields, rows>>             \* List all the parts of one query.
Header == <<"total", "int8">>                                     \* The alias and count type describe even empty output.
Init == /\ phase = "scan" /\ input \in 0..2                         \* Include an empty table and the two-row example.
        /\ wanted \in 0..input                                     \* WHERE can keep any number of these rows.
        /\ mode \in {"all", "zero", "positive", "two", "over"}      \* Include no predicate, equality and strict cutoffs.
        /\ n = 0 /\ fields = <<>> /\ rows = <<>>                    \* Nothing has been encoded yet.
Count == /\ phase = "scan" /\ phase' = "filter"                    \* Compute the group before checking HAVING.
         /\ n' = IF Fault = "where" THEN input ELSE wanted          \* Only surviving input rows count.
         /\ UNCHANGED <<input, wanted, mode, fields, rows>>         \* Preserve the request until encoding.
Keep == CASE mode = "all" -> TRUE                                  \* An omitted predicate always keeps the group.
          [] mode = "zero" -> n = 0                                \* Empty input has a real zero count.
          [] mode = "positive" -> n > 0                            \* Reject zero when the threshold is strict.
          [] mode = "two" -> n > 1                                 \* Two rows pass a threshold of one.
          [] OTHER -> IF Fault = "equal" THEN n >= 2 ELSE n > 2    \* Equality never passes a strict comparison.
Show == IF Fault = "skip" THEN TRUE                                \* Ignoring the predicate emits a forbidden row.
        ELSE IF Fault = "empty" /\ n = 0 THEN FALSE ELSE Keep       \* Do not skip the only group on empty input.
Encode == /\ phase = "filter" /\ phase' = "done"                   \* Send the result after both decisions.
          /\ rows' = IF Show THEN <<n>> ELSE <<>>                   \* At most one row can survive.
          /\ fields' = IF Fault = "header" /\ ~Show THEN <<>> ELSE Header  \* A filtered group still has columns.
          /\ UNCHANGED <<input, wanted, mode, n>>                   \* Encoding cannot change the count.
Next == Count \/ Encode                                             \* Each request takes these two steps.
\* Decide independently which row should appear, using the counts after WHERE.
INV_Group == phase = "done" =>                                     \* Check the client's final response.
    LET pass == mode = "all" \/ (mode = "zero" /\ wanted = 0)       \* No predicate or a matching equality keeps one result.
                \/ (mode = "positive" /\ wanted # 0)                \* Any nonempty input passes a zero cutoff.
                \/ (mode = "two" /\ wanted = 2)                     \* Only two rows exceed one and none exceeds two.
    IN fields = Header /\ rows = IF pass THEN <<wanted>> ELSE <<>>  \* Keep exactly the expected rows and columns.
Spec == Init /\ [][Next]_vars                                      \* Waiting cannot change the response.
===============================================================================
