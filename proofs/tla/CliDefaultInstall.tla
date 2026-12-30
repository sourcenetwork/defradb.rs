--------------------------- MODULE CliDefaultInstall ---------------------------
\* A user starting or setting up a node can race another config writer.
\* The CLI must never replace the other settings, show a partial file, leave
\* temporary files, hide a failed write or skip an uncontested installation.
\* Rust: crates/entry-points/cli/src/config/mod.rs Config::create_if_missing, install_defaults
CONSTANT Fault                                                              \* Test a single incorrect writer at a time.
VARIABLES phase, succeeds, rival, stage, file, failed                          \* Observe both the public file and the private staging file.
vars == <<phase,succeeds,rival,stage,file,failed>>                             \* Success and concurrency are independent.
Init == /\ phase = "missing" /\ succeeds \in BOOLEAN /\ rival \in BOOLEAN       \* The first absence check saw no file.
        /\ stage = "none" /\ file = "none" /\ failed = FALSE                  \* Neither writer has installed its settings yet.
Prepare == /\ phase = "missing" /\ phase' = "staged"                          \* Write defaults in the same directory.
           /\ stage' = IF succeeds THEN "defaults" ELSE "prefix"             \* A write can fail midway.
           /\ file' = IF Fault = "partial" THEN "prefix" ELSE file           \* Never write a prefix under the final name.
           /\ UNCHANGED <<succeeds,rival,failed>>                            \* No result has been reported yet.
Race == /\ phase = "staged" /\ phase' = "publish"                            \* The other writer can install settings before publication.
        /\ file' = IF rival THEN "settings" ELSE file                        \* The file may no longer be absent.
        /\ UNCHANGED <<succeeds,rival,stage,failed>>                          \* Only the destination has changed.
Finish == /\ phase = "publish" /\ phase' = "done"                           \* Make one non-replacing installation attempt.
          /\ file' = IF succeeds /\ (file = "none" \/ Fault = "overwrite")   \* Installation needs both a complete file and a free name.
                     THEN IF Fault = "skip" THEN file ELSE stage ELSE file    \* A winning writer must install all defaults.
          /\ stage' = IF Fault = "leak" THEN stage ELSE "none"               \* Discard any remaining temporary file.
          /\ failed' = (~succeeds /\ Fault # "silent")                       \* Report a failed write but not a competing winner.
          /\ UNCHANGED <<succeeds,rival>>                                     \* Keep the facts for comparison.
Next == Prepare \/ Race \/ Finish                                              \* Check both clean and interrupted installations.
\* A complete file is the only visible outcome, and neither failure nor a competing writer leaves debris.
INV_Install == /\ file # "prefix"                                            \* A reader never sees a partial configuration.
               /\ (phase = "done" =>                                         \* Check the result after the staging handle closes.
                  /\ stage = "none" /\ failed = ~succeeds                     \* Preserve errors and remove temporary files.
                  /\ file = (IF rival THEN "settings" ELSE IF succeeds THEN "defaults" ELSE "none")) \* A competing writer has priority.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
