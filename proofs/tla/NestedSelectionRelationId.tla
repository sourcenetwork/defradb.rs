---- MODULE NestedSelectionRelationId ----
\* A nested selection scans a row, resolves its optional relation, then checks the filter.
\* A matching sibling can keep a row even when the relation is missing.
\* Rust puts lookup before the SelectNode in planner/joins/sub_joins.rs
\* (Planner::apply_relation_sub_joins).
VARIABLES phase, relation, linked, sibling, accepted
\* The broken version checks the ID before the lookup fills it in.
CONSTANT EarlyCheck
\* Every combination of a present relation and a matching sibling is possible.
Init == /\ phase = "scan"
        /\ relation \in BOOLEAN
        /\ linked = FALSE
        /\ sibling \in BOOLEAN
        /\ accepted = FALSE
\* The lookup completes before the final selection check.
Resolve == /\ phase = "scan"
           /\ phase' = "resolved"
           /\ linked' = relation
           /\ UNCHANGED <<relation, sibling, accepted>>
\* The full disjunction uses the resolved ID unless the evaluation order is broken.
Check == /\ phase \in {"scan", "resolved"}
         /\ (phase = "resolved" \/ EarlyCheck)
         /\ phase' = "done"
         /\ accepted' = (sibling \/ (linked /\ ~EarlyCheck))
         /\ UNCHANGED <<relation, linked, sibling>>
\* A finished selection keeps its result.
Done == /\ phase = "done"
        /\ UNCHANGED <<phase, relation, linked, sibling, accepted>>
\* The row advances through lookup and filtering.
Next == Resolve \/ Check \/ Done
\* A completed row matches exactly when the relation exists or its sibling matches.
ExactSelection == phase = "done" => accepted = (relation \/ sibling)
=============================================================================
