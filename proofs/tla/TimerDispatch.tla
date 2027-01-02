--------------------------- MODULE TimerDispatch ----------------------------
\* Rust: crates/foundation/workers/src/pool/deadline.rs, delay_on;
\* worker/timers.rs, sleep_until and Sleep::poll. Compare the due tick to the dispatch clock.
EXTENDS Naturals                                               \* Time in pool microseconds.
CONSTANT Fault                                                  \* Mutate one dispatch path.
VARIABLES phase, local, start, wait, now, target, fired           \* Request, clock and timer state.
vars == <<phase, local, start, wait, now, target, fired>>         \* Complete state.
Cap == 120                                                      \* Small stand-in for the u64 maximum.
Add(t,d) == IF t + d > Cap THEN Cap ELSE t + d                   \* Never wrap a deadline.
Init == /\ phase = "submit" /\ local \in BOOLEAN                \* Current worker or an external caller.
        /\ start \in {100,115} /\ now = start                   \* Include a near-limit start.
        /\ wait \in {0,10} /\ target = 0 /\ fired = FALSE       \* Immediate and nonzero delays.
Submit == /\ phase = "submit" /\ phase' = "queued"             \* Anchor on the selected clock before queuing.
          /\ target' = CASE Fault = "wrap" -> (start + wait) % (Cap + 1) \* Overflow must not wrap.
                           [] Fault = "wrongpool" /\ ~local -> Add(0,wait) \* An unrelated clock.
                           [] OTHER -> Add(now,wait)             \* Store the absolute tick.
          /\ UNCHANGED <<local,start,wait,now,fired>>           \* No time passed yet.
Dispatch == /\ phase = "queued" /\ phase' = "poll"             \* Choose when the queued task first runs.
            /\ now' \in {start,Add(start,4),Add(start,10),Add(start,12)} \* Before, at or after expiry.
            /\ target' = IF (Fault = "local" /\ local) \/ (Fault = "inbox" /\ ~local) \* Old relative wait.
                          THEN Add(now',wait) ELSE target       \* Correct dispatch preserves the stored tick.
            /\ UNCHANGED <<local,start,wait,fired>>            \* No poll yet.
Poll == /\ phase = "poll" /\ phase' = "done"                  \* Observe the first timer poll.
        /\ fired' = IF Fault = "strict" THEN now > target ELSE now >= target \* Equality is due.
        /\ UNCHANGED <<local,start,wait,now,target>>            \* Never move the clock in a poll.
Next == Submit \/ Dispatch \/ Poll                               \* Distinct stages expose queue time.
\* Either dispatch route preserves the original due tick and is ready exactly at expiry.
INV_Dispatch == phase = "done" =>                              \* Inspect the outcome at first poll.
    /\ target = Add(start,wait)                                 \* No shifted deadline.
    /\ fired = (now = Cap \/ now - start >= wait)               \* Expiry includes saturating deadlines.
Spec == Init /\ [][Next]_vars                                   \* The worker may wait between steps.
=============================================================================
