--------------------------- MODULE ScopedReturn ---------------------------
\* A retry caller returns a scoped transaction and its callbacks. A retained
\* reader or a foreign handle can prevent the return. The storage worker must
\* never mask the refusal, commit a stand-in, lose or duplicate either kind
\* of abort callback, or abort an otherwise successful return.
\* Rust: crates/engine/storage/src/backends/regolith/retry.rs RegolithRetryTxn::finish_attempt_io, run_attempt
EXTENDS Naturals                                                        \* Count each dispatched callback.
CONSTANT Fault                                                          \* Perturb one part of the handoff.
VARIABLES phase, reason, error, active, sync, asyncCount, committed       \* Follow one scoped write from return through settlement.
vars == <<phase,reason,error,active,sync,asyncCount,committed>>           \* Keep the reason separate from the reported error.
Init == /\ phase = "return" /\ reason \in {"held","foreign","none"}      \* The reader may be held, released or on the wrong backend.
        /\ error = "none" /\ active = TRUE /\ committed = FALSE                       \* The attempt still holds a stand-in.
        /\ sync = 0 /\ asyncCount = 0                                    \* Both callbacks await their disposition.
Return == /\ phase = "return" /\ phase' = "end"                         \* Recover the actual transaction or refuse the handoff.
          /\ error' = IF Fault = "mask" THEN "none" ELSE reason          \* Forward the original rejection.
          /\ active' = (reason # "none" /\ Fault # "standin")           \* Keep the stand-in unusable on a rejected return.
          /\ UNCHANGED <<reason,sync,asyncCount,committed>>               \* No commit has run yet.
AbortCount == IF reason = "none" THEN 0 ELSE IF Fault = "twice" THEN 2 ELSE 1 \* Resolve a refused bundle once only.
End == /\ phase = "end" /\ phase' = "done"                             \* A successful attempt commits; refusal aborts.
       /\ sync' = IF Fault = "sync" THEN 0 ELSE AbortCount               \* Run synchronous abort work.
       /\ asyncCount' = IF Fault = "async" THEN 0 ELSE AbortCount        \* Dispatch asynchronous abort work.
       /\ committed' = ~active                                          \* The stand-in must never commit.
       /\ UNCHANGED <<reason,error,active>>                             \* Settlement cannot replace the error.
Next == Return \/ End                                                    \* Hand off before settling.
\* Rejection preserves the error and dispatches both aborts once, with no commit.
INV_Return == phase = "done" =>                                         \* Check both refusal routes and a clean return.
  /\ error = reason                                                     \* No callback masks the failure.
  /\ IF reason = "none" THEN committed /\ sync = 0 /\ asyncCount = 0    \* A successful write has no abort work.
     ELSE ~committed /\ sync = 1 /\ asyncCount = 1                      \* Exactly one dispatch of each kind.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
