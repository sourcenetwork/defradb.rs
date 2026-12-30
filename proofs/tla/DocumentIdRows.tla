--------------------------- MODULE DocumentIdRows ---------------------------
\* A client requests IDs from a document mutation or a REST page. Every row must supply a string ID.
\* A bad row must never disappear into a shorter success or become a not-found answer.
\* Keep order, duplicates and empty lists, and never conceal an explicit query error.
\* Rust: crates/engine/query/src/documents/response.rs
\* `doc_ids`, `one`
\* Rust: crates/engine/query/src/documents/mod.rs
\* `take_row_ids`
\* Rust: crates/engine/query/src/rest/operations.rs
\* `extract_doc_ids`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, route, rows, refused, result                          \* Track one request and the observable outcome.
vars == <<phase, route, rows, refused, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ route \in {"mutation", "page"}                            \* Both adapters consume the same rows.
        /\ rows \in {"missing", "null", "numeric", "scalar", "empty", "valid"}  \* Bad middle rows or valid controls.
        /\ refused \in BOOLEAN                                          \* A query error may accompany any data.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<route, rows, refused>>                                \* The same request supplies the answer.
        /\ result' = CASE refused /\ Fault # "priority" -> "refused"       \* The query already failed.
                       [] rows = "valid" -> CASE Fault = "dedup" -> "b,a"  \* Lose the last repeated row.
                                              [] Fault = "sort" -> "a,b,b"  \* Reorder the response.
                                              [] OTHER -> "b,a,b"        \* Return all three rows.
                       [] rows = "empty" -> IF Fault = "empty" THEN "bad" ELSE "[]"  \* No rows is valid.
                       [] route = Fault -> "b,a"                        \* Silently skip the bad middle member.
                       [] rows = Fault -> "not found"                   \* Mistake corruption for absence.
                       [] OTHER -> "bad"                               \* Reject the entire malformed result.
\* The selected adapter must return exactly all valid rows or the right error.
INV_Rows == phase = "done" =>                         \* Only a finished request has a result.
    result = IF refused THEN "refused" ELSE                       \* Explicit errors are authoritative.
             CASE rows = "valid" -> "b,a,b"                          \* Every ID keeps its original position.
               [] rows = "empty" -> "[]"                            \* Empty lists remain distinguishable.
               [] OTHER -> "bad"                                     \* No shortened list or false absence.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
