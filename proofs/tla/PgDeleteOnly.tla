--------------------------- MODULE PgDeleteOnly ---------------------------
\* A SQL client deletes selected rows from a named table, sometimes with an alias.
\* An unquoted ONLY modifier must never dispatch a deletion against the word ONLY, even in mixed case.
\* A quoted table named ONLY must never be refused as a modifier, nor may ordinary aliases or predicates change the target or filter.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs translate_delete
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, target, quoted, alias, result                          \* Track one request and the observable outcome.
vars == <<phase, target, quoted, alias, result>>                           \* Keep every input fixed while deciding.
Modifier == target # "t" /\ ~quoted                             \* Both unquoted spellings denote the keyword.
Refuse == CASE Fault = "route" -> FALSE                           \* The old behavior dispatched against the keyword.
             [] Fault = "case" -> target = "ONLY" /\ ~quoted      \* An exact-case match misses a mixed spelling.
             [] Fault = "quote" -> target # "t"                   \* Ignoring quotes also rejects a legal table.
             [] OTHER -> Modifier                                \* Reject only unsupported syntax.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ target \in {"ONLY", "OnLy", "t"}                      \* Try the modifier in either case or a normal name.
        /\ quoted \in BOOLEAN                                   \* Quoting distinguishes a literal name from the keyword.
        /\ alias \in BOOLEAN                                    \* A normal target may also carry an alias.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<target, quoted, alias>>                                \* The same request supplies the answer.
        /\ result' = IF Refuse THEN <<"unsupported", "none">>         \* Never send a mutation on a modifier.
                     ELSE <<IF alias /\ Fault = "alias" THEN "a" ELSE target, \* A table alias is not the target.
                            IF Fault = "filter" THEN "all" ELSE "id=7">> \* Preserve the predicate.
\* No modifier is a table and no other target or filter changes.
INV_DeleteTarget == phase = "done" =>                         \* Only a finished request has a result.
    result = IF Modifier THEN <<"unsupported", "none">> ELSE <<target, "id=7">> \* A real table still receives the requested filter.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
