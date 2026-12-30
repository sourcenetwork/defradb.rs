--------------------------- MODULE CallbackRefusal ---------------------------
\* A storage caller can receive a transaction callback failure or a latched one.
\* It must never lose the callback identity, reverse the reopen flag, mistake a
\* refusal for a conflict or unknown commit, or confuse it with a log failure.
\* Rust: crates/engine/storage/src/corekv/errors.rs Error::from, Error::at_commit, Error::commit_outcome
CONSTANT Fault                                                      \* Break one field of the error translation.
VARIABLES phase, cause, latch, name, reopen, status, retry            \* Original facts and the returned report.
vars == <<phase, cause, latch, name, reopen, status, retry>>          \* A callback fault is a known refusal.
Init == /\ phase = "engine" /\ cause \in {"before", "classifier", "wal"} \* Include a separate log latch.
        /\ latch = (cause # "before")                               \* Only the first callback failure is local.
        /\ name = "" /\ reopen = FALSE /\ status = "" /\ retry = FALSE \* No diagnosis yet.
Next == /\ phase = "engine" /\ phase' = "done"                      \* Convert and copy the error.
        /\ name' = IF Fault = "name" THEN "" ELSE IF Fault = "log" /\ latch THEN "wal" ELSE cause \* Preserve the reported source.
        /\ reopen' = IF Fault = "flag" THEN ~latch ELSE latch         \* Local failure leaves later writes possible.
        /\ status' = IF Fault = "unknown" THEN "unknown" ELSE "aborted" \* These failures precede application.
        /\ retry' = (Fault = "retry")                                \* No conflict was observed.
        /\ UNCHANGED <<cause, latch>>                                 \* The original facts are fixed.
\* A caller can inspect the original cause and act on the correct recovery instruction.
INV_Refusal == phase = "done" =>                                     \* Compare all returned facts.
    /\ name = cause /\ reopen = latch                                \* Keep both callback facts and distinguish the log.
    /\ status = "aborted" /\ ~retry                                  \* No false uncertainty or conflict retry.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
