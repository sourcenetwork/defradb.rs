------------------------- MODULE GroupFilterInputs -------------------------
\* Rust: crates/engine/query/src/planner/builder/scan_setup.rs build_scan_setup
\* Rust: crates/engine/query/src/mapper/filter/inspection.rs referenced_fields
EXTENDS Naturals, FiniteSets
CONSTANT Mode
VARIABLES members, logical, average, step, available, selected, visible
vars == <<members, logical, average, step, available, selected, visible>>
Rows == {[name |-> "Bob", points |-> 50], [name |-> "John", points |-> 10]}
Wanted == {r \in Rows : r.name = "John"}
Init == /\ members \in BOOLEAN /\ logical \in BOOLEAN /\ average \in BOOLEAN
        /\ step = "project" /\ available = {} /\ selected = {} /\ visible = {}
Need == (IF average THEN Mode # "Average" ELSE Mode # "Count")
        /\ (~logical \/ Mode # "Logical")
Project == /\ step = "project" /\ step' = "match"
           /\ available' = (IF members \/ Need THEN {"name"} ELSE {})
                           \cup (IF average THEN {"points"} ELSE {})
           /\ visible' = IF members \/ Mode = "Leak" THEN {"name"} ELSE {}
           /\ UNCHANGED <<members,logical,average,selected>>
Match == /\ step = "match" /\ step' = "done"
         /\ selected' = IF "name" \in available THEN Wanted ELSE {}
         /\ UNCHANGED <<members,logical,average,visible,available>>
Next == Project \/ Match
INV_Projection == step = "done" =>
    /\ selected = Wanted /\ (average => "points" \in available)
    /\ visible = (IF members THEN {"name"} ELSE {})
Spec == Init /\ [][Next]_vars
================================================================================
