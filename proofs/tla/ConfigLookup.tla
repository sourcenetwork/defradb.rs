---------------------------- MODULE ConfigLookup -----------------------------
\* Rust: Config::load and create_if_missing. An absent root and absent child
\* both count as missing; lookup errors carry their cause and never permit writing.
CONSTANT Fault                                              \* An incorrect lookup policy.
VARIABLES state, operation, outcome, write, phase             \* Observation and effects.
vars == <<state, operation, outcome, write, phase>>           \* Complete state.
Missing == {"noRoot", "noFile"}                             \* First-run cases.
Errors == {"notDirectory", "linkLoop", "accessDenied"}       \* Non-absence failures.
Init == /\ state \in Missing \cup Errors \cup {"file"}        \* Filesystem outcome.
        /\ operation \in {"load", "create"}                  \* Startup or read-only command.
        /\ outcome = "pending" /\ write = FALSE /\ phase = "lookup" \* No access yet.
Expected == CASE state \in Missing -> "defaults"              \* Only absent files use defaults.
              [] state = "file" -> "existing"                \* Do not overwrite existing settings.
              [] OTHER -> state                              \* Retain the cause of failure.
Result == CASE Fault = "skip" /\ state \in Errors -> "defaults" \* Treat lookup failures as missing.
            [] Fault = "cause" /\ state \in Errors -> "writeError" \* Report a later failure.
            [] Fault = "missing" /\ state \in Missing -> "error" \* Refuse legitimate first use.
            [] OTHER -> Expected                             \* Preserve the selected outcome.
Next == /\ phase = "lookup" /\ outcome' = Result              \* Observe one lookup.
        /\ write' = (operation = "create" /\ (Result = "defaults" \/ Fault = "overwrite")) \* No write on failure.
        /\ phase' = "done" /\ UNCHANGED <<state, operation>>  \* Return to caller.
INV_Lookup == phase = "done" => (outcome = Expected /\ write = (operation = "create" /\ state \in Missing)) \* Only on absence.
Spec == Init /\ [][Next]_vars                                \* Stuttering is harmless.
=============================================================================
