----------------------------- MODULE NativeWait --------------------------------
\* Rust: crates/foundation/workers/src/completion.rs, wait_timeout and block_on_timeout.
\* A waiter starts at tick two on a five-tick clock. It gets a value if ready,
\* or waits up to its real deadline. Clock overflow is not a timeout or a panic.
EXTENDS Naturals                                            \* Use a small bounded clock.
CONSTANT Fault                                              \* One unsafe change to the wait.
VARIABLES duration, now, ready, deadline, result, phase       \* Input, bound and observed result.
vars == <<duration, now, ready, deadline, result, phase>>     \* Complete state.
Init == /\ duration \in {0, 1, 3, 4, 9} /\ now \in 2..5        \* At, before and beyond the clock limit.
        /\ ready \in BOOLEAN /\ deadline = 0                 \* Both ready and pending tasks.
        /\ result = "new" /\ phase = "bound"                \* Before deadline conversion.
Limit == 5                                                  \* Final representable tick.
End == 2 + duration                                         \* Mathematical deadline.
Bound == /\ phase = "bound"                                 \* Convert the requested interval.
         /\ deadline' = CASE Fault = "wrap" -> End % 6       \* Overflow becomes an earlier time.
                          [] Fault = "drop" -> Limit + 1    \* Ignore even finite deadlines.
                          [] OTHER -> IF End > Limit THEN Limit + 1 ELSE End \* Nothing beyond five is reached.
         /\ phase' = "poll" /\ UNCHANGED result             \* Check the future next.
Poll == /\ phase = "poll"                                  \* One observation after polling.
        /\ result' = IF Fault = "panic" /\ End > Limit THEN "panic" \* Unchecked addition.
                     ELSE IF ready /\ (Fault # "priority" \/ now < deadline) THEN "ready" \* Completion wins.
                     ELSE IF now >= deadline THEN "timeout" ELSE "pending" \* A finite wait can expire.
        /\ phase' = "done" /\ UNCHANGED deadline             \* Finished this observation.
Next == (Bound \/ Poll) /\ UNCHANGED <<duration, now, ready>> \* Preserve inputs.
\* Ready results are delivered; pending work expires only at a reachable deadline.
INV_Wait == phase = "done" => result = (IF ready THEN "ready" ELSE IF now >= End THEN "timeout" ELSE "pending") \* No overflow exception.
Spec == Init /\ [][Next]_vars                               \* Permit stuttering.
=============================================================================
