---------------------- MODULE AggregateJoinInputs ----------------------
\* Ann has two books (scores 1 and 4) and two articles (ratings 7 and 9).
\* One query counts all books beside two aliases. A second sums both lists
\* while showing just their lowest entries. Neither query asks for helper rows.
\* Rust: crates/engine/query/src/planner/joins/selection.rs build_selection_join_info
\* Rust: crates/engine/query/src/planner/joins/aggregate_joins.rs apply_aggregate_joins
\* Rust: crates/engine/query/src/runner/query/relation_aggregate.rs compute_relation_aggregates
EXTENDS Naturals \* Add each target's contribution exactly once.
CONSTANT Mode \* Each red run breaks just one rule.
VARIABLES phase, counting, reverse, inputs, result, keys \* A request, its bindings and the observable answer.
vars == <<phase, counting, reverse, inputs, result, keys>> \* State across the two transitions.
Public == IF counting THEN {"low", "all", "n"} ELSE {"books", "articles", "total"} \* Only requested names.
Private == {"fullBooks", "fullArticles"} \* The sum needs unfiltered rows from each relation.
First == IF reverse THEN "fullArticles" ELSE "fullBooks" \* Either relation can come first.
Last == IF reverse THEN "fullBooks" ELSE "fullArticles" \* The other comes second.
Init == /\ phase = "plan" /\ counting \in BOOLEAN /\ reverse \in BOOLEAN \* Exercise both queries and both orders.
        /\ inputs = {} /\ result = 0 /\ keys = {} \* No join has been bound or rendered.
Bind == /\ phase = "plan" /\ phase' = "read" \* Record which fields the reductions should read.
        /\ inputs' = IF counting THEN {IF Mode = "First" /\ ~reverse THEN "low" ELSE "all"} \* The full list, not the first alias.
                     ELSE IF Mode = "Overwrite" THEN {Last} ELSE {First, Last} \* A later binding cannot erase the first.
        /\ UNCHANGED <<counting, reverse, result, keys>> \* Only the bindings change.
Read == /\ phase = "read" /\ phase' = "done" \* Compute and strip inputs before returning the row.
        /\ result' = IF counting THEN (IF "all" \in inputs THEN 2 ELSE 1) \* The low list holds only the first book.
                     ELSE (IF "fullBooks" \in inputs THEN 1 + 4 ELSE 1) \* A missing binding falls back to displayed books.
                        + (IF "fullArticles" \in inputs THEN 7 + 9 ELSE 7) \* The same applies to articles.
        /\ keys' = IF counting THEN Public ELSE Public \cup (Private \ (IF Mode = "Leak" THEN {Last} ELSE inputs)) \* Remove both private fields.
        /\ UNCHANGED <<counting, reverse, inputs>> \* Keep the planned inputs for the trace.
Next == Bind \/ Read \* The runner consumes the planner's bindings.
INV_Inputs == phase = "done" => result = (IF counting THEN 2 ELSE 21) /\ keys = Public \* Exact answer and exact response shape.
Spec == Init /\ [][Next]_vars \* Returning the response ends the request.
========================================================================
