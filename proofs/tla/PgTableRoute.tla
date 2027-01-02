--------------------------- MODULE PgTableRoute ---------------------------
\* A client creates a table and later selects its rows.
\* The table name can be quoted or qualified. A successful declaration must
\* never send a document lookup to GraphQL introspection.
\* Rust: crates/database/pg-compat/src/bridge/ddl.rs
\* `translate_create_table`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, root, spelling, result                          \* Track one request and the observable outcome.
vars == <<phase, root, spelling, result>>                           \* Keep every input fixed while deciding.
blocked == /\ (root \in {"__schema", "__type", "__typename"} \/ (Fault = "prefix" /\ root = "__typeExtra"))  \* Check each exact name.
           /\ ~(root = "__schema" /\ Fault = "schema")            \* Schema discovery has no document rows.
           /\ ~(root = "__type" /\ Fault = "type")                \* Single-type discovery is also reserved.
           /\ ~(root = "__typename" /\ Fault = "typename")        \* This root returns the query type's name.
           /\ ~(spelling = "quoted" /\ Fault = "quoted")         \* Quoting cannot make a reserved root readable.
           /\ ~(spelling = "qualified" /\ Fault = "qualified")   \* Check the final component after a qualifier.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ root \in {"__schema", "__type", "__typename", "Items", "__typeExtra"}  \* A common prefix is not an exact match.
        /\ spelling \in {"bare", "quoted", "qualified"}           \* Match the identifier, not SQL punctuation.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<root, spelling>>                                \* The same request supplies the answer.
        /\ result' = IF blocked THEN <<"42601", 0, IF Fault = "keys" THEN 1 ELSE 0>>  \* Refusal must publish nothing.
                       ELSE <<"ok", 1, 1>>                       \* An accepted declaration sends one request and its key.
\* No declared collection may compete with a GraphQL introspection root.
INV_Route == phase = "done" =>                         \* Only a finished request has a result.
    result = IF root \in {"__schema", "__type", "__typename"} THEN <<"42601", 0, 0>> ELSE <<"ok", 1, 1>>  \* Compare status, calls and published keys.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
