---------------- MODULE SqlIdentifierAgreement ----------------
\* An insert builds its key, then checks it before selecting an update row.
\* Rust: pg-compat/src/bridge/dml.rs translate_upsert.
EXTENDS Naturals
\* Disabling normalization plants the reviewed mismatched-column bug.
CONSTANT Normalize
\* phase tracks preparation; selected is the set an update would touch.
VARIABLES phase, selected
\* The whole state is these two values.
vars == <<phase, selected>>
\* No row has been selected before preparing the check.
Init == /\ phase = 0 /\ selected = {}
\* A normalized check selects one row; a mismatched name loses the filter.
Check == /\ phase = 0 /\ phase' = 1
         /\ selected' = IF Normalize THEN {1} ELSE {1, 2}
\* After preparation the check remains stable.
Next == Check
\* An update must never select an unrelated row.
OnlyMatching == selected \subseteq {1}
\* Allow termination once the check has been prepared.
Spec == Init /\ [][Next]_vars
==============================================================
