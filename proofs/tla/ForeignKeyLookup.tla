------------------------ MODULE ForeignKeyLookup ------------------------
\* Four relation paths know only a foreign key. Each must use a prefix when
\* the chosen index has extra columns, and keep exact lookup for one column.
\* Rust owner: crates/engine/query/src/planner/index_selection/types.rs IndexScanType::leading_value.
EXTENDS Naturals
\* Each RED configuration removes the composite guard from one call site.
CONSTANT Unguarded
\* The four paths are inverted parents, direct children, many children and orphans.
Sites == {"inverted", "one", "many", "orphan"}
\* Each lookup records its site, index width and selected mode.
VARIABLES site, fields, phase, prefix
\* These are all state variables.
vars == <<site, fields, phase, prefix>>
\* Every supported width and call site is checked independently.
Init == /\ site \in Sites /\ fields \in 1..3
        /\ phase = "ready" /\ prefix = FALSE
\* The shared constructor chooses the mode before dispatching to storage.
Choose == /\ phase = "ready"
          /\ prefix' = (fields > 1 /\ site # Unguarded)
          /\ phase' = "done"
          /\ UNCHANGED <<site, fields>>
\* After selection the request may pause without changing its mode.
Next == Choose \/ UNCHANGED vars
\* Every composite lookup supplies a prefix instead of an incomplete exact key.
INV_CompositePrefix == phase = "done" /\ fields > 1 => prefix
\* A single-field lookup retains its exact-match mode.
INV_SingleExact == phase = "done" /\ fields = 1 => ~prefix
\* Explore selection for every width at each call site.
Spec == Init /\ [][Next]_vars
=============================================================================
