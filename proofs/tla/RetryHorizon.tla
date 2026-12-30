--------------------------- MODULE RetryHorizon ---------------------------
\* A sender reloads a peer deadline. Its longest configured wait may not be last.
\* The sender must never discard an earlier rung merely because the final one is
\* shorter, or let a stale deadline override the receiver’s waiting time.
\* The sender must not use the final rung as the maximum, expire an exact-boundary
\* wait, forget a receiver hint, or repeat the longest rung in place of the final one.
\* Rust: crates/engine/storage/src/stores/retry_info.rs RetrySchedule::new, RetryInfo::bounded_by, RetryInfo::bounded_at
EXTENDS Naturals, Sequences                                      \* Unit ticks are seconds after the fixed load time.
CONSTANT Fault                                                   \* Mutate one independent policy.
VARIABLES phase, ladder, hint, due, next, repeat                  \* Restore a deadline and look up a later attempt.
vars == <<phase,ladder,hint,due,next,repeat>>                     \* Track the final rung separately from the horizon.
Init == /\ phase = "read" /\ ladder \in {<<120,5>>, <<5,120>>} \* Same intervals in opposite orders.
        /\ hint \in {0,150} /\ due \in {60,120,121,150,170}      \* Exercise the inclusive boundary and receiver delays.
        /\ due >= hint /\ next = 0 /\ repeat = 0                  \* Recorded deadlines already respect the receiver.
Max(a,b) == IF a >= b THEN a ELSE b                             \* The two-rung instance needs one comparison.
Bound == IF Fault = "last" THEN ladder[2] ELSE Max(ladder[1],ladder[2]) \* The longest interval is not necessarily final.
Next == /\ phase = "read" /\ phase' = "done"                    \* Inspect a reloaded, persisted marker.
        /\ next' = IF due > Max(Bound,hint) \/ (Fault = "edge" /\ due = Bound) THEN (IF Fault = "hint" THEN 0 ELSE hint) ELSE due \* Do not shorten a legal retry.
        /\ repeat' = IF Fault = "repeat" THEN Bound ELSE ladder[2] \* Attempts beyond the last rung repeat its own delay.
        /\ UNCHANGED <<ladder,hint,due>>                          \* The input is unchanged.
\* Reload must preserve valid waits and retain the receiver floor without changing the repeating interval.
INV_Horizon == phase = "done" =>                                 \* Both schedules have the same maximum, 120.
    /\ next = (IF due <= 120 \/ due = hint THEN due ELSE hint)     \* Only a deadline beyond both bounds is stale.
    /\ repeat = ladder[2]                                        \* Preserve the original order of the schedule.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
