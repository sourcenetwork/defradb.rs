--------------------------- MODULE NumberedManifest ---------------------------
\* A native opener checks CURRENT and the numbered manifest it names before
\* initializing a directory, with or without a worker pool. It must never write
\* into such a store or reject an empty lock, unrelated name or missing target.
\* Rust: crates/engine/storage/src/backends/regolith/foreign.rs refuse_foreign, numbered_manifest
CONSTANT Fault                                                        \* Each control drops a check from the directory probe.
VARIABLES phase, pointer, present, locked, placed, foreign, writes     \* The engine may use a worker or the caller's thread.
vars == <<phase,pointer,present,locked,placed,foreign,writes>>          \* Track evidence and the first write separately.
Init == /\ phase = "probe" /\ pointer \in {"numbered","other","none"} \* Read a numbered pointer, unrelated contents or no file.
        /\ present \in BOOLEAN /\ locked \in BOOLEAN /\ placed \in BOOLEAN \* A bare lock is not enough to identify an engine.
        /\ foreign = FALSE /\ writes = FALSE                           \* The folder is untouched at entry.
Probe == /\ phase = "probe" /\ phase' = "open"                       \* Inspect the folder before engine initialization.
         /\ foreign' = IF placed /\ Fault = "placed" THEN FALSE        \* Worker placement does not hide local directories.
                         ELSE (pointer = "numbered" /\ (present \/ Fault = "missing")) \* Require the named file to exist.
                             \/ (locked /\ Fault = "lock")              \* An empty lock alone must pass.
                             \/ (pointer = "other" /\ present /\ Fault = "syntax") \* Only a numeric local manifest counts.
         /\ writes' = (Fault = "early")                                \* Never initialize before deciding.
         /\ UNCHANGED <<pointer,present,locked,placed>>                 \* The scan cannot alter its evidence.
Open == /\ phase = "open" /\ phase' = "done"                        \* Refuse or allow the normal initialization path.
        /\ writes' = (writes \/ ~foreign \/ Fault = "ignore")           \* No engine write on refusal.
        /\ UNCHANGED <<pointer,present,locked,placed,foreign>>           \* Keep the original directory verdict.
Next == Probe \/ Open                                                   \* Always inspect first.
\* A coherent foreign directory must remain untouched, and incomplete evidence cannot refuse an open.
INV_Directory == /\ (phase = "open" => ~writes)                       \* No side effects before the decision.
                 /\ (phase = "done" => (foreign = (pointer = "numbered" /\ present)) /\ (writes = ~foreign)) \* Only the foreign case is refused.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
