--------------------------- MODULE LensHostConfig ---------------------------
\* An operator runs lens-host on an array of documents. Only a recognized configuration may run.
\* A misspelled module list must never return the original array as a successful transformation.
\* Valid lists are executed in order; an empty pipeline must preserve even null entries.
\* Rust: tools/lens-host/src/main.rs
\* `HostConfig`, `run`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, key, present, extra, result                          \* Track one request and the observable outcome.
vars == <<phase, key, present, extra, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ key \in {"Lenses", "Lens", "lenses", "LENSES"}          \* Three accepted spellings and one typo.
        /\ present \in BOOLEAN                                      \* Distinguish an empty list from an increment.
        /\ extra \in BOOLEAN                                        \* Another unrecognized key may be present.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<key, present, extra>>                                \* The same request supplies the answer.
        /\ result' = CASE key = "LENSES" -> IF Fault = "ignore" THEN "7,null" ELSE "error"  \* Unsupported names cannot mean empty.
                       [] extra /\ Fault # "mixed" -> "error"            \* Reject an extra key alongside an accepted one.
                       [] ~present -> IF Fault = "null" THEN "7" ELSE "7,null"  \* Identity keeps null entries.
                       [] Fault = "skip" \/ (key = "lenses" /\ Fault = "lower") -> "7,null"  \* Ignore an increment.
                       [] key = "Lens" /\ Fault = "singular" -> "error"   \* Drop an existing alias.
                       [] OTHER -> "8,null"                               \* Increment the input once.
\* Only supported configurations succeed and a nonempty list must change the sample value.
INV_Host == phase = "done" =>                         \* Only a finished request has a result.
    result = CASE extra \/ key = "LENSES" -> "error"              \* A bad file never writes a success.
                [] present -> "8,null"                                  \* The recognized transform changes seven to eight.
                [] OTHER -> "7,null"                                    \* Identity leaves both elements alone.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
