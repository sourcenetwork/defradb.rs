--------------------- MODULE VariablePosition ---------------------
\* An invalid declared type must be rejected before an operation runs.
\* A request arrives directly, through mutation preparation, or in an explicit transaction.
\* Rust anchors: runner/executor.rs run_prepared, runner/prepare.rs prepare_mutations,
\* runner/turn.rs run_turn_with_delegation, and query_parse/variable_positions.rs plus
\* query_parse/variable_positions_disabled.rs check.
\* Use standard model-checker operators.
EXTENDS TLC
\* Each RED run skips one entry or nested field path; GREEN skips neither.
CONSTANTS UncheckedEntry, UncheckedPath
\* Remember the entry, field path, type compatibility and request progress.
VARIABLES entry, path, fits, phase
\* Together these variables describe the request's progress.
vars == <<entry, path, fits, phase>>
\* Start before validation with either possible type relationship.
Init == /\ entry \in {"direct", "prepare", "turn"} \* Any of the three Rust entry points.
        \* Nested commit links and version counts need the same validation as root arguments.
        /\ path \in {"argument", "rootCommitLink", "versionCommitLink", "versionCount",
                      "commitAggregate", "commitSignature", "commitGroup", "arrayFilter",
                      "journalDirective"}
        /\ fits \in BOOLEAN \* The declaration might or might not fit.
        \* No entry has run its check yet.
        /\ phase = "received"
\* Validation either rejects the request or lets it execute.
Validate == /\ phase = "received"
            \* An entry with a working check refuses a mismatch.
            /\ phase' = IF entry /= UncheckedEntry /\ path /= UncheckedPath /\ ~fits
                        THEN "rejected" ELSE "executed"
            \* The route and declaration do not change during the request.
            /\ UNCHANGED <<entry, path, fits>>
\* Terminal requests stay terminal.
Next == Validate
\* A request with a mistyped declaration must never execute.
NoMistypedExecution == phase = "executed" => fits
\* The only protocol step is validation, with stuttering afterward.
Spec == Init /\ [][Next]_vars
===================================================================
