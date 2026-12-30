--------------------------- MODULE SharedStoreClose ---------------------------
\* Two handles close the same store while a transaction is still using it.
\* A waiting caller can time out or leave. No caller may report success until
\* all readers leave and finalization succeeds. Failure must not stop a retry,
\* and success must never run the engine finalizer a second time.
\* Rust: crates/engine/storage/src/backends/regolith/store.rs RegolithStore::close, StoreInner
EXTENDS Naturals                                                        \* Count completed engine closes.
CONSTANT Fault                                                           \* Each red run breaks one part of close.
VARIABLES phase, readers, admitted, published, closes, success, first     \* Track two handles, one reader and one finalizer.
vars == <<phase, readers, admitted, published, closes, success, first>>          \* Carry every observation through the step.
Init == /\ phase = "start" /\ readers = 1 /\ admitted = TRUE            \* One transaction is still using the shared handle.
        /\ first \in {"wait","timeout","cancel","failure"}                \* The first wait can leave, or its finalizer can fail.
        /\ published = FALSE /\ closes = 0 /\ success = FALSE             \* No close is complete yet.
Begin == /\ phase = "start" /\ phase' = "wait"                           \* The first handle stops admission.
         /\ admitted' = (Fault = "reopen")                               \* Nobody can start a transaction while closing.
         /\ UNCHANGED <<readers,published,closes,success,first>>           \* The current reader stays live.
Observe == /\ phase = "wait" /\ phase' = "release"                       \* A second handle observes the closing flag.
           /\ success' = (Fault = "early")                               \* A flag alone is never success.
           /\ published' = (first \in {"timeout","cancel"} /\ Fault = "abandoned") \* A lost waiter cannot publish.
           /\ UNCHANGED <<first,readers,closes,admitted>>                 \* No finalizer has run.
Release == /\ phase = "release" /\ phase' = "finish" /\ readers' = 0    \* The reader releases the last transaction slot.
           /\ UNCHANGED <<first,published,closes,success,admitted>>        \* It does not close the engine itself.
Finish == /\ phase = "finish" /\ phase' = "retry"                       \* The first caller may no longer own the wait.
          /\ closes' = IF first = "wait" THEN 1 ELSE 0                    \* Only a successful finalizer counts.
          /\ published' = (first = "wait" \/ (first = "failure" /\ Fault = "failed")) \* Failed persistence cannot publish success.
          /\ UNCHANGED <<first,readers,success,admitted>>                   \* A second caller can now finish.
Retry == /\ phase = "retry" /\ phase' = "done" /\ success' = TRUE        \* A second caller retries or shares a success.
         /\ closes' = IF published /\ Fault # "duplicate" THEN closes ELSE closes+1 \* Serialize the finalizer.
         /\ published' = TRUE /\ UNCHANGED <<first,readers,admitted>>      \* Return only after publishing completion.
Next == Begin \/ Observe \/ Release \/ Finish \/ Retry                       \* Both callers share the one lifecycle.
\* A successful close must be real, final and unique even after a dropped wait.
INV_Final == /\ (phase # "start" => ~admitted)                            \* No admission once close begins.
             /\ (published = (closes = 1))                                 \* Only an actual completed close can be shared.
             /\ (success => published /\ readers = 0)                      \* No premature return.
             /\ (phase = "done" => success /\ closes = 1)                  \* No duplicate successful finalization.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
