---------------------------- MODULE ReceiverLoss ----------------------------
\* Rust: events/src/subscription.rs into_receiver and channel_bus.rs record_overflow.
\* Take a one-slot receiver before or after its first attempted overflow.
EXTENDS Naturals                                         \* Losses are cumulative until reset.
CONSTANT Fault                                           \* One broken observation per control.
VARIABLES takeEarly, stop, losses, observed, closed, phase \* Bus and consumer state.
vars == <<takeEarly, stop, losses, observed, closed, phase>> \* Every state component.
Init == /\ takeEarly \in BOOLEAN /\ stop \in BOOLEAN      \* Both conversion orders and overflow policies.
        /\ losses = 0 /\ observed = 0 /\ closed = FALSE  \* One pending event, no overflow yet.
        /\ phase = "full"                               \* The next publish cannot fit.
Drop == /\ phase = "full"                               \* Record the first lost publication.
        /\ losses' = IF Fault = "detach" /\ takeEarly THEN 0 ELSE 1 \* Keep observing producer updates.
        /\ closed' = stop /\ phase' = "take"             \* A closing subscription is still drainable.
        /\ UNCHANGED observed                           \* No consumer has reset the count.
Take == /\ phase = "take"                               \* Late conversion must retain prior losses.
        /\ losses' = IF Fault = "clear" /\ ~takeEarly THEN 0 ELSE losses \* Do not reinitialize.
        /\ phase' = "reset" /\ UNCHANGED <<observed, closed>> \* Taking the receiver does not reopen it.
Reset == /\ phase = "reset"                             \* Atomically observe all pending drops.
         /\ observed' = losses /\ losses' = IF Fault = "stale" THEN losses ELSE 0 \* Count once.
         /\ phase' = "done" /\ UNCHANGED closed         \* Reading does not change admission policy.
Next == (Drop \/ Take \/ Reset) /\ UNCHANGED <<takeEarly, stop>> \* One conversion history.
INV_Loss == phase = "done" => observed = 1 /\ losses = 0 /\ closed = stop \* Exactly one loss.
Spec == Init /\ [][Next]_vars                            \* Stuttering preserves the shared observation.
=============================================================================
