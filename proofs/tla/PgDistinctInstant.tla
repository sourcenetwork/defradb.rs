--------------------------- MODULE PgDistinctInstant ---------------------------
\* A SQL client requests distinct projected rows from a collection.
\* Offsets can spell the same instant, but spelling matters for ordinary text.
\* Never drop a later instant, merge unequal tuples or return two copies of a null.
\* Rust: crates/database/pg-compat/src/handler/query_distinct.rs
\* `handle_distinct`, `distinct_rows`
\* Rust: crates/database/pg-compat/src/encode.rs
\* `resolve_fields`, `encode_rows`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, kind, pair, result                          \* Track one request and the observable outcome.
vars == <<phase, kind, pair, result>>                           \* Keep every input fixed while deciding.
stampMatch == CASE pair = "offset" -> Fault # "raw"                       \* Ignore offset spelling for timestamps only.
                [] pair = "later" -> Fault = "truncate"                      \* Retain the complete instant.
                [] pair = "missing" -> Fault # "absent"                      \* Missing and explicit null encode identically.
                [] pair = "null" -> Fault # "nulls"                         \* Two nulls have one representative.
                [] OTHER -> Fault # "identity"                              \* Document IDs outside the projection do not participate.
textMatch == IF pair = "offset" THEN Fault = "coerce" ELSE pair # "later"   \* Treat different text spellings as distinct.
merge == CASE kind = "stamp" -> stampMatch                                  \* One timestamp key.
           [] kind = "text" -> textMatch                                    \* One text key.
           [] OTHER -> stampMatch /\ (textMatch \/ Fault = "drop")           \* A tuple must agree in both fields.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ kind \in {"stamp", "text", "tuple"}                            \* The query may include a second projected cell.
        /\ pair \in {"offset", "later", "null", "equal", "missing"}       \* Include equivalent spellings, unrelated times and nulls.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<kind, pair>>                                \* The same request supplies the answer.
        /\ result' = IF merge THEN <<1, IF Fault = "rewrite" THEN "rewritten" ELSE "first">> ELSE <<2, "first">>  \* Keep original rows, not their normalized keys.
\* The number of output rows and first representative must match the projected SQL values.
INV_Distinct == phase = "done" =>                         \* Only a finished request has a result.
    result = IF pair \in {"null", "equal", "missing"} \/ (pair = "offset" /\ kind = "stamp") THEN <<1, "first">> ELSE <<2, "first">>  \* Only identical projected tuples share a representative.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
