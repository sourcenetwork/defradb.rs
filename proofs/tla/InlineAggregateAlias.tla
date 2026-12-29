-------------------------- MODULE InlineAggregateAlias -------------------------
\* A caller labels the scalar marker "scores" and asks for the array
\* sum alongside it. Either order must return both numbers, not two
\* copies of the marker. No temporary key should appear in the answer.
EXTENDS Naturals
\* Rust: crates/engine/query/src/document/mapping.rs render_aggregate_input, aggregate_input
\* Rust: crates/engine/query/src/planner/builder/scan_setup.rs build_scan_setup
\* Rust: crates/engine/query/src/runner/query/nested.rs execute_nested_select_with_planner
\* Rust: crates/engine/query/src/runner/query/relation_aggregate.rs compute_relation_aggregates
CONSTANT Mode \* Break one guard at a time.
VARIABLES label, first, marker, sum, phase, source, result, keys \* Selection and result for one row.
vars == <<label, first, marker, sum, phase, source, result, keys>> \* State across planning and execution.
Init == /\ label \in {"scores", "tag"} /\ first \in BOOLEAN \* Both aliases and selection orders.
        /\ marker \in {40,90} /\ sum \in {0,5} \* A changed marker and an empty or populated array.
        /\ phase = "plan" /\ source = "" /\ result = 0 /\ keys = {} \* Nothing bound yet.
Bind == /\ phase = "plan" /\ phase' = "execute" \* Pick the array input once.
        /\ source' = IF label = "scores" /\ Mode # "Collide" /\ ~(first /\ Mode = "First") \* Detect a taken name in either order.
                      THEN "private" ELSE "scores" \* Use a private key only when needed.
        /\ UNCHANGED <<label, first, marker, sum, result, keys>> \* No row values change during planning.
Run == /\ phase = "execute" /\ phase' = "done" \* Execute the aggregate and clean the row.
       /\ result' = IF source = label \/ (Mode = "Lookup" /\ label = "scores") THEN marker ELSE sum \* Follow the binding, not the alias.
       /\ keys' = {label, "total", source} \ (CASE Mode = "Leak" -> {} \* Broken cleanup exposes the input.
                                                [] Mode = "Remove" -> {"scores", source} \* Removing by name can hide the marker.
                                                [] OTHER -> {source}) \* Remove only the temporary input.
       /\ UNCHANGED <<label, first, marker, sum, source>> \* Preserve the original row.
Next == Bind \/ Run \* Bind before reading.
INV_Source == phase = "done" => result = sum /\ keys = {label,"total"} \* Correct sum and exactly two requested keys.
Spec == Init /\ [][Next]_vars \* Start with an unbound selection.
================================================================================
