--------------------------- MODULE CliSdlPublish ---------------------------
\* Two CLI users can prepare schemas for the same missing file. An ordinary
\* creator must never truncate an older file, trust a stale absence check,
\* or report success after losing the race. A user who requests replacement
\* must not be refused just because the path is occupied.
\* Rust: crates/entry-points/cli/src/commands/sdl.rs SdlGenerateArgs::write_output
EXTENDS Naturals                                                            \* A number stands for each distinct complete schema.
CONSTANT Fault                                                              \* Try a broken publication rule.
VARIABLES phase, prior, first, replace, file, won                             \* Record both the final bytes and the successful callers.
vars == <<phase,prior,first,replace,file,won>>                                \* Either creator can reach the path first.
Init == /\ phase = "prepared" /\ prior \in {0,3} /\ first \in {1,2}           \* Zero means missing and three means a preexisting file.
        /\ replace \in BOOLEAN /\ file = prior /\ won = {}                    \* Both commands have prepared their output.
Claim == /\ phase = "prepared" /\ phase' = "claimed"                         \* The first ordinary creator checks and claims atomically.
         /\ file' = IF prior = 0 \/ Fault = "truncate" THEN first ELSE prior  \* An existing file must survive refusal.
         /\ won' = IF prior = 0 THEN {first} ELSE {}                          \* Only the creator reports success.
         /\ UNCHANGED <<prior,first,replace>>                                 \* Retain the inputs for the second caller.
Other == 3 - first                                                           \* Use the other prepared schema.
Allowed == (replace /\ Fault # "deny") \/ (prior = 0 /\ Fault = "stale")     \* The second caller must not trust the earlier observation.
Finish == /\ phase = "claimed" /\ phase' = "done"                            \* The path is now occupied in either order.
          /\ file' = IF Allowed THEN Other ELSE file                          \* Only explicit replacement changes the file.
          /\ won' = IF Allowed \/ Fault = "silent" THEN won \cup {Other} ELSE won \* Report refusals rather than pretending both succeeded.
          /\ UNCHANGED <<prior,first,replace>>                                \* Neither producer changes its input.
Next == Claim \/ Finish                                                       \* Follow both possible arrival orders.
\* Permission and the actual state at publication decide the contents and the winner, not an earlier check.
INV_Claim == phase = "done" =>                                               \* Check the actual file and which caller was refused.
  /\ file = (IF replace THEN Other ELSE IF prior = 0 THEN first ELSE prior)    \* Without permission the original bytes remain.
  /\ won = ((IF prior = 0 THEN {first} ELSE {}) \cup (IF replace THEN {Other} ELSE {})) \* Only authorized writers succeed.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
