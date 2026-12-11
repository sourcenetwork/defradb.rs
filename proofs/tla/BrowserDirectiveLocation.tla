------------------------- MODULE BrowserDirectiveLocation -------------------------
\* The browser validates a directive's name and location before deciding which
\* operation or branch to run. A skipped branch cannot hide a malformed directive.
\* Rust: crates/engine/query/src/runner/introspection_disabled/document.rs validate_directives.
\* The two switches represent the name and location checks.
CONSTANTS CheckName, CheckLocation
\* The directive classification and placement stay unchanged while checking it.
VARIABLES kind, selection, argument, phase
\* Check the argument shape before any operation can execute.
CheckArgument == TRUE
\* Red leaves argument shape unchecked.
Off == FALSE
\* Literal booleans and variable references are the two valid input shapes.
ValidArgument == argument \in {"boolean", "variable"}
\* Only inclusion directives can appear in executable documents, on selections.
Legal == kind = "inclusion" /\ selection
\* A directive may be built in for executable or schema use, or entirely unknown.
Init == /\ kind \in {"inclusion", "schema", "unknown"}
        /\ selection \in BOOLEAN \* The location may be a selection or a definition.
        /\ argument \in {"boolean", "variable", "missing", "duplicate", "wrongName", "wrongLiteral"}
        /\ phase = "checking" \* No operation or branch has been selected.
\* Verify that the name is known and that the location supports the directive.
Check == /\ phase = "checking"
         /\ phase' = IF (kind # "unknown" \/ ~CheckName)
                        /\ (Legal \/ kind = "unknown" \/ ~CheckLocation)
                        /\ (kind /= "inclusion" \/ ~CheckArgument \/ ValidArgument)
                     THEN "accepted" ELSE "rejected"
         /\ UNCHANGED <<kind, selection, argument>>
\* Checking can pause without changing the directive.
Spec == Init /\ [][Check]_<<kind, selection, argument, phase>>
\* Unknown names always fail.
INV_KnownName == phase = "accepted" => kind # "unknown"
\* A known name must be legal at its location.
INV_AllowedLocation == phase = "accepted" /\ kind # "unknown" => Legal
\* Valid inclusion directives cannot be refused by either guard.
INV_NoFalseRefusal == phase = "rejected" => ~(Legal /\ ValidArgument)
\* A permitted inclusion directive still must have a well-formed argument.
INV_ValidArgument == phase = "accepted" /\ Legal => ValidArgument
=============================================================================
