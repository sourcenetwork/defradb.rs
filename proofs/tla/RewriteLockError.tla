--------------------------- MODULE RewriteLockError ---------------------------
\* A process opens the rewrite lock. Another writer may hold it, or the filesystem
\* may refuse the operation. Only a busy lock warrants waiting for another program.
\* The operator must never lose a file error’s kind or its lock path.
\* The opener must not suppress genuine contention advice, blame another writer
\* for a file failure, report the store instead of its lock, or discard the cause.
\* Rust: crates/engine/storage/src/backends/regolith/rewrite/protocol.rs RewriteLock::take, lock_error
CONSTANT Fault                                                  \* Break one part of the diagnosis.
VARIABLES phase, kind, advice, path, cause                       \* Input failure and the report shown to the operator.
vars == <<phase,kind,advice,path,cause>>                         \* The store and lock have distinct paths.
Init == /\ phase = "failed" /\ kind \in {"exists","denied","full","other"} \* Opening the lock failed.
        /\ advice = FALSE /\ path = "" /\ cause = ""             \* No report yet.
Next == /\ phase = "failed" /\ phase' = "done"                 \* Return one diagnosis.
        /\ advice' = ((kind = "exists" /\ Fault # "busy") \/ Fault = "wait") \* Only an existing holder permits waiting advice.
        /\ path' = IF advice' \/ Fault = "path" THEN "store" ELSE "lock" \* File errors name the lock operation.
        /\ cause' = IF advice' \/ Fault = "cause" THEN "" ELSE kind \* The I/O cause remains typed.
        /\ UNCHANGED kind                                        \* The reporter cannot change the original failure.
\* The diagnosis must distinguish a competing process from an actual filesystem refusal.
INV_Diagnosis == phase = "done" =>                              \* Compare advice, path and cause after classification.
    /\ advice = (kind = "exists")                               \* No spurious or missing contention advice.
    /\ path = (IF advice THEN "store" ELSE "lock")               \* Identify the affected resource.
    /\ cause = (IF advice THEN "" ELSE kind)                     \* Retain the original I/O kind.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
