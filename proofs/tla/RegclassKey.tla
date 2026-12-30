--------------------------- MODULE RegclassKey ---------------------------
\* A client asks the SQL catalog which columns make up a table’s primary key.
\* An unqualified name and its public-qualified spelling must return the same ordered keys.
\* Quotes must never become part of the name, erase its case or turn another schema into public.
\* Rust: crates/database/pg-compat/src/bridge/catalog/predicates.rs regclass_of, public_relation
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, schema, table, quoted, result                          \* Track one request and the observable outcome.
vars == <<phase, schema, table, quoted, result>>                           \* Keep every input fixed while deciding.
Visible == CASE schema="absent" -> Fault#"bare"                \* Unqualified names are local.
             [] schema="public" -> Fault#"qualified"              \* Explicit public is also local.
             [] schema="quoted public" -> Fault#"schema"          \* Quoting public does not change it.
             [] OTHER -> Fault="foreign"                         \* A broken check aliases another schema.
Decoded == IF quoted /\ Fault="quotes" THEN "delimited"          \* A retained delimiter misses the name.
           ELSE IF table="TodoItem" /\ Fault="fold" THEN "todoitem" ELSE table \* A bad fold loses mixed case.
Keys(t) == CASE t="todo" -> IF Fault="order" THEN <<"position","session_id">> ELSE <<"session_id","position">> \* Metadata supplies both columns in order.
             [] t="TodoItem" -> <<"code">>                       \* This key belongs to an exact spelling.
             [] OTHER -> <<>>                                    \* No table supplies a key for a miss.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ schema \in {"absent","public","quoted public","other","quoted PUBLIC"} \* Only the first three forms name this schema.
        /\ table \in {"todo","TodoItem","todoitem"}              \* Include a name that differs only in case.
        /\ quoted \in BOOLEAN                                    \* Test both bare and delimited identifiers.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<schema, table, quoted>>                                \* The same request supplies the answer.
        /\ result' = IF Visible THEN Keys(Decoded) ELSE <<>> \* Only public lookups can find keys.
\* Check the exact key list for every quoted name and schema, including misses.
INV_Keys == phase = "done" =>                         \* Only a finished request has a result.
    result = IF schema \in {"other", "quoted PUBLIC"} THEN <<>> \* A foreign schema must not reveal public keys.
             ELSE CASE table="todo" -> <<"session_id","position">> \* Keep composite key order.
                    [] table="TodoItem" -> <<"code">>             \* Preserve the exact mixed-case name.
                    [] OTHER -> <<>>                              \* A differently cased name is a miss.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
