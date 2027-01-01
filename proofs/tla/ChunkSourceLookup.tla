-------------------------- MODULE ChunkSourceLookup --------------------------
\* A planner decides whether to skip a join before the reader checks access.
\* Only a chunk's source shares the root gate. A partial key needs a prefix.
\* Rust: crates/engine/query/src/planner/builder/filter_prep.rs chunk_source_filter
\* and crates/engine/query/src/plan/fk_lookup.rs scan. When a filter needs
\* a join, crates/engine/query/src/plan/type_join/join_side.rs JoinSide::target
\* must not look for a copy of the source key on an unrelated target.
CONSTANT Bug \* Each negative run breaks one choice.
VARIABLES chunk, eligible, readable, composite, many, back, plan, scan, result, targetFK
inputs == <<chunk, eligible, readable, composite, many, back>> \* One request.
vars == <<inputs, plan, scan, result, targetFK>> \* The request and progress so far.
Init == /\ chunk \in BOOLEAN \* Is the row a generated chunk?
        /\ eligible \in BOOLEAN \* Is this a pure top-level source ID condition?
        /\ readable \in BOOLEAN \* May the reader see the target?
        /\ composite \in BOOLEAN \* Does the index have a trailing field?
        /\ many \in BOOLEAN \* Are several keys requested?
        /\ back \in {"absent", "primary", "secondary"} \* What did the target declare?
        /\ targetFK = FALSE \* No target lookup before planning.
        /\ plan = "new" \* No join choice yet.
        /\ scan = "new" \* No scan choice yet.
        /\ result = "waiting" \* Assume a matching stored ID.
Plan == /\ plan = "new" \* Choose once.
        /\ plan' = IF (chunk \/ Bug = "ordinary") /\ (eligible \/ Bug = "shape")
                   THEN "local" ELSE "join" \* A join checks the target separately.
        /\ targetFK' = (plan' = "join" /\ \* Only joins need a target.
              (back = "primary" \/ (back = "absent" /\ Bug = "copy"))) \* Never copy the owner's key.
        /\ scan' = IF (composite /\ Bug # "suffix") \/ (many /\ Bug # "batch") \/ Bug = "simple"
                   THEN "prefix" ELSE "exact" \* Only a complete single key is exact.
        /\ UNCHANGED <<inputs, result>> \* No reads yet.
Read == /\ plan # "new" /\ result = "waiting" \* Run the chosen plan once.
        /\ result' = IF (~chunk \/ readable) /\ (plan = "local" \/ readable)
                     THEN "visible" ELSE "hidden" \* Chunks inherit parent visibility.
        /\ UNCHANGED <<inputs, plan, scan, targetFK>> \* The request stays fixed.
Spec == Init /\ [][Plan \/ Read]_vars \* Planning precedes reading.
\* No unreadable target can make the matching row visible.
Access == result = "visible" => readable
\* A mixed or nested condition must retain its join.
Shape == plan = "local" => eligible
\* Only a real primary back-reference owns a target key in a single-valued join.
Target == targetFK = (plan = "join" /\ back = "primary")
\* Exact lookup is reserved for one ID on one field, and required there.
Key == scan # "new" => ((scan = "exact") <=> (~composite /\ ~many))
=============================================================================
