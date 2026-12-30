---- MODULE Float32Input ----
\* A client adds a row or updates a previous one. A number that overflows
\* Float32 must not publish any part of the new row, even in a nullable list.
\* Rust: crates/engine/query/src/plan/mutation/create_conversions.rs
\* `checked_float32`, `json_array_to_normal_value_with_kind`
\* Select one incorrect guard in each red run.
CONSTANT Fault
\* Track the field shape, conversion outcome, earlier row and current stored row.
VARIABLES kind, outcome, prior, stored, done
\* All shapes have an ordinary finite input; the narrow ones can also overflow.
Narrow == {"scalar", "list", "nullable"}
\* Choose a field kind and an input that can be represented in JSON.
Init == /\ kind \in Narrow \cup {"wide"}
        \* Try both signs, a fitting number, and an actual null in a nullable list.
        /\ outcome \in (IF kind = "nullable" THEN {"null", "ok", "high", "low"} ELSE {"ok", "high", "low"})
        \* An add starts empty; an update starts with a previous value.
        /\ prior \in {"empty", "original"}
        \* No part of the new row is visible yet.
        /\ stored = prior /\ done = FALSE
\* Reject either sign only when the destination needs narrowing.
Refuse == /\ (kind \in Narrow \/ Fault = "wide")
          \* A nullable element still needs a finite number when it is not null.
          /\ ~(kind = "nullable" /\ Fault = "nullable")
          \* Both infinite results are failures.
          /\ outcome \in {"high", "low"} /\ Fault # "skip"
\* Convert the whole input before publishing the row.
Next == /\ stored' = (IF Refuse THEN prior ELSE "new")
        \* Record the decision, keeping the original input unchanged.
        /\ done' = TRUE /\ UNCHANGED <<kind, outcome, prior>>
\* Only finite or genuinely null Float32 values and all fitting Float64 values publish.
INV_Write == done => stored = (IF kind = "wide" \/ outcome \in {"ok", "null"} THEN "new" ELSE prior)
====
