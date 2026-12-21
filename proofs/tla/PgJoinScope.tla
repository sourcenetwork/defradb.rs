-------------------------- MODULE PgJoinScope --------------------------
\* A parenthesized join can hide an ordering clause several levels down.
\* Describe and Execute must refuse it before looking at any column. An
\* ARRAY subquery also starts a new scope: never seek its fields outside it.
\* Rust: crates/database/pg-compat/src/bridge/join.rs validate_outer_query,
\* crates/database/pg-compat/src/handler/query_join/predicate.rs PredicateScope::resolve.
CONSTANT Mode  \* Green follows the bridge. Each red run breaks one decision.
VARIABLES clauses, predicate, badColumn  \* A client request, before binding.
Init == /\ clauses \in SUBSET {"outer", "middle", "inner"}  \* Levels with ORDER BY or FETCH.
        /\ predicate \in {"plain", "subquery", "array", "in"}  \* IN has a left operand before the nested query.
        /\ badColumn \in BOOLEAN  \* A bad column appears before any subquery in predicate traversal order.
Next == UNCHANGED <<clauses, predicate, badColumn>>  \* Both paths inspect the same request.
Bind == IF badColumn THEN "column" ELSE "ok"  \* The first name lookup can fail before a nested query is reached.
InScope == predicate = "plain" \/ (Mode = "Array" /\ predicate = "array")  \* Red leaks the inner column.
Unsupported == IF Mode = "Nested" THEN "outer" \in clauses ELSE clauses # {}  \* Visit every query level.
Describe == IF Unsupported THEN "window"  \* Check the enclosing query before entering its predicate.
            ELSE IF Mode = "In" /\ predicate = "in" THEN "scope"  \* Red rejects the whole IN before visiting its left operand.
            ELSE IF badColumn \/ InScope THEN Bind ELSE "scope"  \* Stop at the first error in the predicate.
Execute == IF Mode = "Precedence" /\ badColumn THEN Bind ELSE Describe  \* Red tries to bind too soon.
\* A request with any unsupported ordering must never silently change its page.
INV_Nested == clauses # {} => Describe = "window"  \* Refuse even when a bad column occurs first in the predicate.
\* Inner columns cannot be interpreted as joined columns, even if names match.
INV_Scope == (clauses = {} /\ predicate # "plain") =>  \* A nested query follows zero or more outer names.
             Describe = (IF badColumn THEN "column" ELSE "scope")  \* Only a preceding lookup error outranks the scope refusal.
\* The same request has the same refusal at both stages.
INV_Precedence == Execute = Describe  \* Neither path may reorder the checks.
=============================================================================
