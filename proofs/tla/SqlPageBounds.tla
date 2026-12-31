--------------------------- MODULE SqlPageBounds ---------------------------
\* A SQL client pages through ordered rows with literals or bound parameters.
\* A null LIMIT removes only the cap and a null OFFSET removes only the skip.
\* A zero cap must never turn into an unbounded read, and invalid values must still fail.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs
\* `translate_query`
\* Rust: crates/database/pg-compat/src/bridge/catalog/bind.rs
\* `window_value`, `row_window`
EXTENDS Naturals, Sequences                                            \* The fixture has three ordered rows.
CONSTANT Fault                                                          \* Alter one optional-bound decision in each red run.
VARIABLES phase, mode, cap, skip, rest, result                           \* Keep the original inputs and the observed rows.
vars == <<phase, mode, cap, skip, rest, result>>                         \* A request has one fixed pair of bounds.
Rows == <<"A", "B", "C">>                                             \* Ordinary reads and joins each supply three rows.
Init == /\ phase = "offset" /\ mode \in {"literal", "bound", "join"}    \* Try direct and bound values and the existing join path.
        /\ cap \in {"null", "zero", "one", "invalid"}                    \* A malformed value must not become an omitted cap.
        /\ skip \in {"null", "zero", "one", "invalid"}                   \* Choose the skip independently of the cap.
        /\ rest = <<>> /\ result = <<>>                                 \* No rows have been emitted.
Offset == /\ phase = "offset" /\ phase' = "limit"                     \* Skip before taking a prefix.
          /\ rest' = IF skip = "one" /\ ~(Fault = "offset" /\ cap = "null") THEN Tail(Rows) ELSE Rows \* A null limit cannot clear the skip.
          /\ UNCHANGED <<mode, cap, skip, result>>                      \* No answer until both operands have been checked.
Limit == /\ phase = "limit" /\ phase' = "done"                        \* Apply the independent cap or reject invalid input.
         /\ result' = CASE (cap = "invalid" \/ skip = "invalid") /\ Fault # "invalid" -> <<"error">> \* Invalid values are not null.
                        [] Fault = mode /\ (cap = "null" \/ skip = "null") -> <<"error">> \* A valid optional bound must not fail translation.
                        [] cap = "zero" /\ Fault # "zero" -> <<>>        \* Zero is an empty page.
                        [] cap = "one" /\ ~(Fault = "limit" /\ skip = "null") -> <<Head(rest)>> \* A missing skip leaves the limit intact.
                        [] OTHER -> rest                                \* Without a cap every remaining row is returned.
         /\ UNCHANGED <<mode, cap, skip, rest>>                         \* Retain the original request as evidence.
Next == Offset \/ Limit                                                 \* Compute one page in two steps.
\* Compare the exact page against an independent enumeration of expected rows.
INV_Page == phase = "done" => result = CASE cap = "invalid" \/ skip = "invalid" -> <<"error">> \* Either bad argument refuses the request.
                                      [] cap = "zero" -> <<>>          \* No rows for zero, even with a skip.
                                      [] cap = "one" -> IF skip = "one" THEN <<"B">> ELSE <<"A">> \* Return the first remaining row.
                                      [] skip = "one" -> <<"B", "C">>  \* Skip just the first row.
                                      [] OTHER -> Rows                  \* Neither bound restricts this page.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
