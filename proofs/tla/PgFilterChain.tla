--------------------------- MODULE PgFilterChain ---------------------------
\* A client submits a long SQL filter that fits the statement nesting limit.
\* Writing one nested group per comparison can overwhelm the document parser.
\* Flattening a chain must not lose a term or mix a neighboring AND with an OR.
\* Rust: crates/database/pg-compat/src/bridge/expr.rs
\* `translate_binary_op`, `collect_terms`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, all, mixed, inverted, a, b, c, result                          \* Track one request and the observable outcome.
vars == <<phase, all, mixed, inverted, a, b, c, result>>                           \* Keep every input fixed while deciding.
Join(kind, x, y) == IF kind THEN x /\ y ELSE x \/ y                  \* AND requires both inputs; OR requires at least one.
outer == all # inverted                                             \* Leaf truth values have already absorbed the negation.
inner == outer # mixed                                              \* Only the adjoining group may use another operator.
wanted == Join(outer, Join(inner, a, b), c)                          \* Evaluate the original grouped expression.
depth == IF Fault = "pair" \/ (mixed /\ Fault # "mix") THEN 2 ELSE 1  \* A boundary stays nested, a chain does not.
kind == IF Fault = "not" THEN all ELSE outer                        \* Preserve the operator after pushing down NOT.
decision == IF Fault = "first" THEN Join(kind, b, c)                \* A bad splice can drop the first comparison.
            ELSE IF Fault = "last" THEN Join(kind, a, b)             \* Both ends of the list matter.
            ELSE IF Fault = "middle" THEN Join(kind, a, c)           \* A repeated group cannot skip its middle term.
            ELSE IF mixed /\ Fault # "mix" THEN Join(kind, Join(inner, a, b), c)  \* The other operator forms a child.
            ELSE Join(kind, a, Join(kind, b, c))                    \* One same-operator list can fold from either end.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ all \in BOOLEAN                                         \* The outer group can be AND or OR.
        /\ mixed \in BOOLEAN                                       \* An opposite operator must remain a separate child.
        /\ inverted \in BOOLEAN                                    \* A pushed-down NOT reverses both operators.
        /\ a \in BOOLEAN /\ b \in BOOLEAN /\ c \in BOOLEAN           \* A row supplies three leaf decisions.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<all, mixed, inverted, a, b, c>>                                \* The same request supplies the answer.
        /\ result' = <<depth, decision>>                              \* Check the emitted shape and whether the row passes.
\* A flat chain stays shallow and every row retains its original Boolean decision.
INV_Filter == phase = "done" =>                         \* Only a finished request has a result.
    result = <<IF mixed THEN 2 ELSE 1, wanted>>                         \* One level per operator group, not per comparison.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
