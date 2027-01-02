--------------------------- MODULE LoggerOverrides ---------------------------
\* An operator turns on debug logging for one target prefix without changing other loggers.
\* A malformed directive must never install a partial filter. Valid directives must never erase
\* unrelated levels, lose a later equal-prefix setting or defeat a more specific target.
\* Rust: crates/entry-points/cli/src/logging/filter.rs apply_overrides
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, base, rule, target, child, result                          \* Track one request and the observable outcome.
vars == <<phase, base, rule, target, child, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ base \in {"info", "debug"}                            \* Start with configured or environment logging.
        /\ rule \in {"none", "valid", "key", "level", "missing"} \* Reject an invalid final directive, even after a valid one.
        /\ target \in {"db", "db::read", "other"}           \* Only the first two targets share a prefix.
        /\ child \in BOOLEAN                                     \* A more specific environment level can suppress child events.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<base, rule, target, child>>                                \* The same request supplies the answer.
        /\ result' = IF rule \notin {"none", "valid"} /\ Fault # rule THEN "error" \* Never install a partially parsed list.
                     ELSE IF target = "db::read" /\ child /\ Fault # "child" THEN "off" \* Keep a more specific filter.
                     ELSE IF rule = "none" THEN IF Fault = "empty" THEN "off" ELSE base \* Without overrides keep current levels.
                     ELSE IF target = "other" /\ Fault # "leak" THEN base \* Unrelated events keep their default.
                     ELSE IF Fault = "ignore" THEN base ELSE "debug" \* The last db directive sets debug.
\* Only a valid matching prefix can alter the base filter.
INV_Levels == phase = "done" =>                         \* Only a finished request has a result.
    result = CASE rule \in {"key", "level", "missing"} -> "error" \* A malformed override rejects the entire setting.
                [] child /\ target = "db::read" -> "off"          \* Longest matching prefix wins.
                [] rule = "valid" /\ target # "other" -> "debug"  \* Enable only the selected target family.
                [] OTHER -> base                                   \* Respect the original filter everywhere else.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
