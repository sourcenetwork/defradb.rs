--------------------------- MODULE DefinitionInput ---------------------------
\* A CLI caller sends JSON as a patch, migration or lens configuration.
\* Only a positional dash requests stdin. A file named dash must remain a file.
\* Two positional dashes must fail before reading input or contacting the node.
\* Rust: crates/entry-points/cli/src/commands/client/mod.rs
\* `definition_input`
\* Rust: crates/entry-points/cli/src/commands/client/collection/document.rs
\* `execute`
\* Rust: crates/entry-points/cli/src/commands/client/lens.rs
\* `execute`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, command, primary, secondary, result                          \* Track one request and the observable outcome.
vars == <<phase, command, primary, secondary, result>>                           \* Keep every input fixed while deciding.
Expected(s) == IF s = "dash" THEN "pipe" ELSE s                 \* Inline and literal file values are not stdin.
Supply(s, position) == CASE s = "file" /\ Fault = "path" -> "pipe" \* Mistaking a file name for stdin sends different bytes.
                         [] s = "dash" /\ Fault = position -> "literal" \* One broken command sends the marker instead of its JSON.
                         [] OTHER -> Expected(s)                  \* Use the chosen source without changing the other one.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ command \in {"patch", "add", "set"}                   \* Exercise all three request shapes.
        /\ primary \in {"text", "dash", "file"}                    \* The file path may itself be a dash.
        /\ secondary \in (IF command = "patch" THEN {"text", "dash", "file", "none"} ELSE {"none"}) \* Only a patch has an optional migration.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<command, primary, secondary>>                                \* The same request supplies the answer.
        /\ result' = IF primary = "dash" /\ secondary = "dash" /\ Fault # "twice" THEN "reject" \* Reject ambiguity before opening input.
                     ELSE <<command, Supply(primary, command), Supply(secondary, "migration")>> \* Send the same values as the corresponding inline request.
\* A request must carry each selected source exactly once or be rejected locally.
INV_Input == phase = "done" =>                         \* Only a finished request has a result.
    result = IF primary = "dash" /\ secondary = "dash" THEN "reject" \* Never submit a shared stdin request.
             ELSE <<command, Expected(primary), Expected(secondary)>> \* Do not send a literal marker or substitute a file.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
