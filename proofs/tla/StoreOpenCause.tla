--------------------------- MODULE StoreOpenCause ---------------------------
\* A store caller opens a directory or checks a rewritten copy. The engine can
\* fail during open, read, write, verification or close. The adapter must never
\* erase the action, kind or OS code, classify by wording, or turn a tally
\* mismatch into a device failure.
\* Rust: crates/engine/storage/src/backends/regolith/mod.rs engine_failure
CONSTANT Fault                                                              \* Break one part of error translation at a time.
VARIABLES phase, operation, cause, os, context, kind, code, full              \* Observe the diagnostic and the typed public error.
vars == <<phase,operation,cause,os,context,kind,code,full>>                  \* The input includes the operation that failed.
Init == /\ phase = "map" /\ cause \in {"full","other","mismatch"}            \* A failed comparison is not an I/O error.
        /\ operation \in {"open","read","write","verify","close"}           \* Exercise every engine boundary of the rewrite.
        /\ os \in {"none","present"}                                       \* Direct device failures can include an OS code.
        /\ (cause = "mismatch" => (operation = "verify" /\ os = "none"))    \* Only verification compares the tally.
        /\ context = "" /\ kind = "" /\ code = "none" /\ full = FALSE             \* The caller has not seen the cause yet.
Map == /\ phase = "map" /\ phase' = "classify"                             \* Translate once without flattening I/O into text.
       /\ context' = IF Fault = "action" THEN "" ELSE operation             \* Keep the failing action in the diagnostic.
       /\ code' = IF Fault = "code" THEN "none" ELSE os                     \* Do not drop a supplied OS code.
       /\ kind' = CASE Fault = "erase" -> "backend"                        \* Losing the type hides storage exhaustion.
                     [] Fault = "tally" /\ cause = "mismatch" -> "other"   \* A comparison error must not become an I/O failure.
                     [] OTHER -> cause                                      \* Normally keep the cause as supplied.
       /\ UNCHANGED <<operation,cause,os,full>>                              \* Keep the evidence for the final check.
Classify == /\ phase = "classify" /\ phase' = "done"                       \* The public predicate uses only the kind.
            /\ full' = (kind = "full" \/ Fault = "guess")                  \* Diagnostic text cannot make the disk full.
            /\ UNCHANGED <<operation,cause,os,context,kind,code>>            \* The caller cannot alter the cause.
Next == Map \/ Classify                                                      \* Record the failure before inspecting it.
\* An open failure names the action and preserves every device fact without misclassifying a mismatch.
INV_Cause == phase = "done" =>                                              \* Check only completed responses.
  /\ context = operation /\ kind = cause /\ code = os                        \* No action, kind or OS code disappears.
  /\ full = (cause = "full")                                                \* The predicate is true exactly for storage exhaustion.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
