--------------------------- MODULE BackgroundStorageFull ---------------------------
\* A flush or compaction fails and the engine refuses a new write. The storage
\* adapter must never lose the job name or source kind, report an uncertain
\* commit, retry a conflict that did not happen, or classify by message text.
\* Rust: crates/engine/storage/src/corekv/errors.rs Error::from, Error::is_storage_full
CONSTANT Fault                                                         \* Each red control drops an error fact.
VARIABLES phase, job, full, saysFull, kind, named, retry, outcome, code  \* Observe both the original failure and the client's response.
vars == <<phase,job,full,saysFull,kind,named,retry,outcome,code>>        \* Keep the job name independent of the device error.
Init == /\ phase = "map" /\ job \in {"flush","compaction"}            \* A background job refuses a new write before it lands.
        /\ full \in BOOLEAN /\ saysFull \in BOOLEAN                      \* The diagnostic can disagree with the OS kind.
        /\ kind = FALSE /\ named = "" /\ retry = FALSE                   \* Start without a translated failure.
        /\ outcome = "none" /\ code = "none"                          \* No commit result or client response yet.
Map == /\ phase = "map" /\ phase' = "respond"                        \* Carry the typed source into the commit refusal.
       /\ kind' = (full /\ Fault # "erase")                             \* Never reduce the cause to text alone.
       /\ named' = IF Fault = "context" THEN "" ELSE job               \* Preserve which job failed.
       /\ retry' = (Fault = "retry")                                    \* A background failure is not a write conflict.
       /\ outcome' = IF Fault = "uncertain" THEN "unknown" ELSE "refused" \* The engine applied nothing.
       /\ UNCHANGED <<job,full,saysFull,code>>                           \* Do not change the source evidence.
Respond == /\ phase = "respond" /\ phase' = "done"                   \* The response mapper classifies the converted cause.
           /\ code' = IF (IF Fault = "text" THEN saysFull ELSE kind) THEN "STORAGE_FULL" ELSE "none" \* Use only the typed kind.
           /\ UNCHANGED <<job,full,saysFull,kind,named,retry,outcome>>   \* The response cannot change commit facts.
Next == Map \/ Respond                                                  \* Translate the source before building a response.
\* The refusal retains context and cannot authorize retry or fabricate a full disk.
INV_Failure == phase = "done" =>                                       \* Check every pair of kind and wording for each job.
  /\ named = job /\ kind = full /\ ~retry /\ outcome = "refused"        \* Keep job, source and pre-apply classification.
  /\ ((code = "STORAGE_FULL") = full)                                  \* Only a full device gets the public code.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
