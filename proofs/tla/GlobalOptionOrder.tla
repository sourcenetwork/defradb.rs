--------------------------- MODULE GlobalOptionOrder ---------------------------
\* An operator passes one global option twice and may place a command between the values.
\* The last explicit value must win, never a default or the earlier value. Moving a flag must not
\* cause a conflict. Lists must still accumulate and duplicate local flags must still conflict.
\* Rust: crates/entry-points/cli/src/cli.rs
\* `global_precedence`, `Cli`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, kind, placement, count, result                          \* Track one request and the observable outcome.
vars == <<phase, kind, placement, count, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ kind \in {"global", "local", "list"}                  \* Only single-value globals use the new rule.
        /\ placement \in {"before", "split", "after"}           \* Put the command before, between or after the flags.
        /\ count \in 0..2                                      \* Compare an environment default with one or two flags.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<kind, placement, count>>                                \* The same request supplies the answer.
        /\ result' = IF count = 0 THEN IF Fault = "default" THEN "unset" ELSE "env" \* A default matters only without explicit values.
                     ELSE IF count = 1 THEN IF Fault = "env" THEN "env" ELSE "first" \* One flag beats a default.
                     ELSE IF kind = "local" THEN IF Fault = "local" THEN "last" ELSE "conflict" \* Local options keep their rule.
                     ELSE IF kind = "list" THEN IF Fault = "list" THEN "last" ELSE "both" \* Lists still collect both entries.
                     ELSE IF Fault = placement THEN "conflict"   \* A misplaced flag must not become a usage error.
                     ELSE IF Fault = "first" THEN "first" ELSE "last" \* Choose the last explicit setting.
\* The last explicit global value wins without changing lists or local conflicts.
INV_Global == phase = "done" =>                         \* Only a finished request has a result.
    result = CASE count = 0 -> "env"                                 \* Use the environment when omitted.
                [] count = 1 -> "first"                          \* Keep an explicit value at any command level.
                [] kind = "list" -> "both"                       \* Keep both members.
                [] kind = "local" -> "conflict"                  \* No policy change for local arguments.
                [] OTHER -> "last"                               \* Command placement has no effect.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
