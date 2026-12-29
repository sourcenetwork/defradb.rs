---------------------------- MODULE ViewRelationCount ---------------------------
\* Rust: crates/engine/query/src/planner/view_builder.rs build_view_mapping, build_view_plan
\* Rust: crates/engine/query/src/planner/cached_view_builder.rs build_cached_view_plan
\* Rust: crates/engine/query/src/runner/query/relation_aggregate.rs compute_relation_aggregates
CONSTANT Mode
VARIABLES cached, children, selection, step, input, count, output
vars == <<cached, children, selection, step, input, count, output>>
Init == /\ cached \in BOOLEAN /\ children \in {0, 1, 2}
        /\ selection \in {"hidden", "books", "titles"}
        /\ step = "map" /\ input = "hidden" /\ count = 0 /\ output = {}
Supply == (cached /\ Mode # "SkipCache") \/ (~cached /\ Mode # "SkipLive")
MapInput == /\ step = "map" /\ step' = "read"
            /\ input' = IF selection = "hidden" /\ Supply THEN "books" ELSE selection
            /\ UNCHANGED <<cached, children, selection, count, output>>
Read == /\ step = "read" /\ step' = "done"
        /\ count' = IF input = "hidden" \/ (input = "titles" /\ Mode = "Alias") THEN 0 ELSE children
        /\ output' = IF selection = "hidden" /\ Mode # "Leak" THEN {} ELSE {input}
        /\ UNCHANGED <<cached, children, selection, input>>
Next == MapInput \/ Read
INV_Projection == step = "done" =>
                  /\ count = children
                  /\ output = (IF selection = "hidden" THEN {} ELSE {selection})
Spec == Init /\ [][Next]_vars
================================================================================
