------------------------- MODULE ExplainPlanShape -------------------------
\* Rust: tools/integration-test/src/scenario/matcher/explain.rs
\* `is_plan_node`, `trim_pattern`, `find_target`, `match_explain_graph`, `match_explain_scan`.
\* The scenario matcher compares a plan with a scan under a cursor or
\* all-documents wrapper. The scan fetches two rows. A cursor can request
\* one or five rows, and an unrelated attribute can also contain a scan.
\* The matcher must keep each wrapper and its scan child, search through
\* the wrapper to find the scan, and report the scan's fetch count. It must
\* never follow an attribute as a plan edge or treat the requested page size
\* as part of the plan shape or as the number of rows fetched.
EXTENDS Naturals, Sequences                                                  \* Preserve wrapper and child order.
CONSTANT Mode                                                                \* One matcher fault for each RED.
VARIABLES phase,key,size,shape,found,fetches                                  \* Pattern, named target and scan count.
vars == <<phase,key,size,shape,found,fetches>>                                 \* All mutable state.
Plan == {"cursorNode","allDocsNode"}                                          \* Only these wrappers in this model.
Init == /\ phase="input" /\ key \in Plan \cup {"extraNode"} /\ size \in {1,5} \* Include an object-valued attribute.
        /\ shape = <<>> /\ found=FALSE /\ fetches=0                              \* Nothing has matched yet.
Match == LET edge == (key \in Plan /\ Mode # (IF key="cursorNode" THEN "Cursor" ELSE "Group")) \/ Mode="Suffix"            \* Keep structural keys, not every suffix.
         IN /\ phase="input" /\ phase'="done" /\ UNCHANGED <<key,size>>       \* Observe one explanation three ways.
            /\ shape'=(IF ~edge THEN <<>> ELSE IF Mode="Page" THEN <<key,size,"scanNode">> \* Do not keep page size.
                       ELSE IF Mode="Child" THEN <<key>> ELSE <<key,"scanNode">>) \* No missing child.
            /\ found'=(edge /\ Mode # "Stop")                               \* Target search follows the same edge.
            /\ fetches'=(IF edge THEN IF Mode="Count" THEN size ELSE 2 ELSE 0) \* Read the scan, not the requested size.
Next == Match                                                                \* A single completed comparison.
INV_Shape == phase="done" =>                                                  \* Compare against the emitted tree.
    IF key="extraNode" THEN shape = <<>> /\ ~found /\ fetches=0                  \* No walk through arbitrary metadata.
    ELSE shape = <<key,"scanNode">> /\ found /\ fetches=2                        \* Both real wrappers retain the scan.
Spec == Init /\ [][Next]_vars                                 \* Compare shape, target lookup and reported fetches for a wrapped scan.
================================================================================
