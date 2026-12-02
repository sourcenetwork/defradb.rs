------------------------- MODULE PreparedPathLens -------------------------
\* A file can change between preparation, registration and reopen.
\* The prepared bytes must be what runs, even when the file disappears.
\* Rust: crates/database/db/src/definition/migration/committed_lenses.rs PreparedLens::new.
\* Recovery: crates/database/db/src/definition/migration/prepared_path.rs recover_path_modules.
EXTENDS Naturals
\* Disabling the snapshot plants the old mutable-path bug.
CONSTANTS Snapshot, Authentic
\* The file, prepared bytes, saved bytes, stage and executed bytes.
VARIABLES file, prepared, saved, stage, executed
\* All state used by the next-state relation.
vars == <<file, prepared, saved, stage, executed>>
\* Start with one module on disk and nothing prepared or executed.
Init == /\ file = 1 /\ prepared = 0 /\ saved = 0 /\ stage = 0 /\ executed = 0
\* Preparation captures the file once and stores precisely those bytes.
Prepare == /\ stage = 0 /\ prepared' = file /\ saved' = file
           /\ stage' = 1 /\ UNCHANGED <<file, executed>>
\* An external writer replaces or deletes the file at any stage.
Change == /\ file' \in {0, 1, 2} /\ UNCHANGED <<prepared, saved, stage, executed>>
\* Initial registration and reopen both load the saved snapshot, not the path.
Run == /\ stage \in {1, 3} /\ executed' = IF Snapshot THEN saved ELSE file
       /\ stage' = stage + 1 /\ UNCHANGED <<file, prepared, saved>>
\* Recovery accepts bytes only when their content identity matches the prepared DAG.
\* Content addressing is assumed collision-free, so verified identity means equal bytes.
Recover == /\ stage = 2 /\ \E candidate \in {0, 1, 2}:
               /\ (Authentic => candidate = prepared) /\ saved' = candidate
           /\ stage' = 3 /\ UNCHANGED <<file, prepared, executed>>
\* Every possible step is preparation, file mutation or a registration.
Next == Prepare \/ Change \/ Run \/ Recover
\* Once registered, the code executed is exactly the prepared code.
INV_PreparedBytes == stage \notin {2, 4} \/ executed = prepared
\* The system may pause between steps.
Spec == Init /\ [][Next]_vars
=============================================================================
