--------------------------- MODULE StoreOpenCause ---------------------------
\* A store caller opens a directory or checks a rewritten copy. The engine can
\* fail during open, read, write, verification or close. The adapter must never
\* erase the action, kind or OS code, classify by wording, or turn a tally
\* mismatch into a device failure.
\* Rust: crates/engine/storage/src/backends/regolith/mod.rs engine_failure
\* Rust: crates/engine/storage/src/backends/regolith/rewrite/copy.rs verify_and_mark
CONSTANT Fault                                                               \* Break one part of error translation at a time.
VARIABLES phase, operation, source, cause, os, wording,                       \* Keep the original input for comparison.
          context, tag, kind, code, full                                     \* Observe the diagnostic and the typed public error.
vars == <<phase, operation, source, cause, os, wording,                       \* Record the input and the current step.
          context, tag, kind, code, full>>                                   \* Include every output in the state.
Device == source \in {"io", "latched"}                                       \* Only these engine errors carry an I/O cause.
Report == CASE source = "io" -> "io"                                         \* A direct failure stays ordinary I/O.
            [] source = "latched" -> "latched"                               \* The caller must see the log latch.
            [] OTHER -> "backend"                                            \* Neither of the remaining cases is a device error.
Init == /\ phase = "map"                                                     \* Start just before reporting the failure.
        /\ source \in {"io", "latched", "other", "mismatch"}                 \* The tally check is separate from the three engine arms.
        /\ operation \in {"open", "read", "write", "verify", "close"}         \* Exercise each failed operation.
        /\ (source = "mismatch" => operation = "verify")                      \* Only verification compares the tally.
        /\ cause \in (IF Device THEN {"full", "denied", "other"} ELSE {"none"}) \* The kind need not match the wording.
        /\ os \in (IF Device THEN {"none", "a", "b"} ELSE {"none"})          \* A raw code can be absent or have distinct values.
        /\ wording \in {"disk full", "other"}                                \* Even a non-device error can mention disk space.
        /\ context = "" /\ tag = "" /\ kind = "" /\ code = "none"            \* The caller has not received a result yet.
        /\ full = FALSE                                                      \* No storage-full decision has been made.
Map == /\ phase = "map" /\ phase' = "classify"                               \* Report the failure before asking whether the disk is full.
       /\ context' = IF source = "mismatch" \/ Fault = "action"              \* A tally mismatch has its own diagnostic.
                     THEN "" ELSE operation                                  \* Every engine error names its operation.
       /\ code' = IF Fault = "code" THEN "none" ELSE os                      \* Keep any supplied OS code.
       /\ kind' = IF Fault = "kind" /\ cause = "denied" THEN "other" ELSE cause \* Do not replace a specific kind with a generic one.
       /\ tag' = CASE Fault = "erase" /\ Device -> "backend"                 \* Flatten a device error into text.
                   [] Fault = "latch" /\ source = "latched" -> "io"          \* Lose only the latch, not the cause.
                   [] Fault = "backend" /\ source = "other" -> "io"          \* Mistake an unrelated engine failure for I/O.
                   [] Fault = "tally" /\ source = "mismatch" -> "io"         \* Mistake a failed copy comparison for I/O.
                   [] OTHER -> Report                                        \* Otherwise apply the normal translation.
       /\ UNCHANGED <<operation, source, cause, os, wording, full>>          \* Keep the input for comparison.
Classify == /\ phase = "classify" /\ phase' = "done"                         \* Ask the public storage-full question.
            /\ full' = ((tag \in {"io", "latched"} /\ kind = "full")        \* Both typed variants can report a full device.
                        \/ (Fault = "guess" /\ wording = "disk full"))       \* The faulty classifier trusts diagnostic text.
            /\ UNCHANGED <<operation, source, cause, os, wording,             \* The input stays fixed.
                           context, tag, kind, code>>                         \* Classification cannot rewrite the reported error.
Next == Map \/ Classify                                                      \* Translate once and then classify.
\* The caller must see the right error variant, device evidence and storage-full decision.
INV_Cause == phase = "done" =>                                               \* Inspect the completed response.
  /\ (source # "mismatch" => context = operation)                             \* Every engine arm names the operation.
  /\ tag = (IF Device THEN source ELSE "backend")                             \* Keep the latch distinct and the tally outside I/O.
  /\ kind = cause /\ code = os                                               \* No device fact changes.
  /\ full = (cause = "full")                                                 \* Wording is not evidence of exhaustion.
Spec == Init /\ [][Next]_vars                                                \* Pauses do not change the result.
=============================================================================
