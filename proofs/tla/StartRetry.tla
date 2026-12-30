--------------------------- MODULE StartRetry ---------------------------
\* An operator can replace the file’s retry intervals when starting a node.
\* The loader must never reject a repaired file, accept empty or zero effective
\* intervals, ignore a valid override, or skip checks for a different command.
\* Rust: crates/entry-points/cli/src/config/mod.rs Config::load, Config::validate, Config::retry_schedule
EXTENDS Sequences                                                     \* Empty, positive and zero-bearing lists.
CONSTANT Fault                                                        \* Break one validation boundary.
VARIABLES phase, start, file, flag, chosen, ok                         \* Parsed values and the result of startup.
vars == <<phase, start, file, flag, chosen, ok>>                       \* A flag is present only for start.
Good(xs) == xs # <<>> /\ 0 \notin {xs[i] : i \in DOMAIN xs}           \* Empty lists and zeros are invalid.
Init == /\ phase = "load" /\ start \in BOOLEAN                         \* Include commands that never call start.
        /\ file \in {<<>>, <<1,0>>, <<5>>}                            \* The file can be valid or need an override.
        /\ flag \in IF start THEN {<<>>, <<1,600>>, <<1,0>>} ELSE {<<>>} \* Empty stands for no flag.
        /\ chosen = file /\ ok = FALSE                                \* Load the original values first.
Next == /\ phase = "load" /\ phase' = "done"                          \* Validate after the effective list is chosen.
        /\ chosen' = IF flag = <<>> \/ Fault = "ignore" THEN file ELSE flag \* A start flag replaces the file.
        /\ ok' = ((Good(chosen') \/ (~start /\ Fault = "other")        \* Non-start commands still validate.
                   \/ (chosen' = <<>> /\ Fault = "empty")             \* A missing ladder is not a default.
                   \/ (chosen' = <<1,0>> /\ Fault = "zero"))          \* A zero interval is never accepted.
                   /\ (Fault # "early" \/ Good(file)))                \* Stale file values cannot veto a valid flag.
        /\ UNCHANGED <<start, file, flag>>                             \* Neither input is edited on disk.
\* The schedule must be precisely the supplied override or the original validated file.
INV_Schedule == phase = "done" =>                                     \* Compare the effective list and verdict.
    /\ chosen = (IF flag # <<>> THEN flag ELSE file)                   \* A valid replacement is not ignored.
    /\ ok = (chosen \in {<<5>>, <<1,600>>})                           \* Exactly the positive examples can start.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
