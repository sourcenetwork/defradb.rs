---------------------------- MODULE TimeoutOrder ------------------------------
\* Rust: crates/foundation/workers/src/pool/deadline.rs, timeout_on.
\* The work is either ready immediately or gated until after a pending poll.
\* Both sources may be ready by the time the caller wakes up.
EXTENDS Naturals                                             \* Poll and drop counts.
CONSTANT Fault                                               \* One broken ordering rule.
VARIABLES phase, initial, timer, result, polls, drops          \* The race and work lifetime.
vars == <<phase, initial, timer, result, polls, drops>>        \* Complete state.
Init == /\ initial \in BOOLEAN /\ timer \in {"pending", "fired", "stopped"} \* Timer state at decision time.
        /\ phase = "first" /\ result = "waiting" /\ polls = 0 /\ drops = 0 \* Nothing consumed.
First == /\ phase = "first" /\ UNCHANGED <<initial, timer>>   \* Try work before waiting.
         /\ polls' = 1 /\ drops' = IF initial THEN 1 ELSE 0   \* Work yields or finishes.
         /\ result' = IF initial THEN (IF Fault = "first" THEN timer ELSE "work") ELSE "waiting" \* Ready output wins.
         /\ phase' = IF initial THEN "done" ELSE "resume"    \* Gate opens before resuming.
Resume == /\ phase = "resume" /\ UNCHANGED <<initial, timer>> \* Completed timers take precedence now.
          /\ polls' = IF timer = "pending" \/ Fault = "repoll" THEN 2 ELSE 1 \* Skip work if the deadline ended.
          /\ result' = CASE polls' = 2 -> "work"             \* Released gate returns immediately.
                          [] Fault = "cause" -> "fired"       \* Incorrectly erase shutdown.
                          [] OTHER -> timer                   \* Preserve the timer outcome.
          /\ drops' = IF Fault = "leak" THEN 0 ELSE 1        \* Dispose of the original future once.
          /\ phase' = "done"                                 \* Outcome recorded.
Next == First \/ Resume                                       \* At most two caller polls.
\* First-poll success wins; thereafter a terminal timer returns its cause and prevents another work poll.
INV_Order == phase = "done" => /\ drops = 1                   \* Work never outlives the result.
                               /\ result = IF initial \/ timer = "pending" THEN "work" ELSE timer \* Correct winner.
                               /\ polls = IF initial \/ timer # "pending" THEN 1 ELSE 2 \* Correct poll count.
Spec == Init /\ [][Next]_vars                                 \* Terminal stutters are allowed.
=============================================================================
