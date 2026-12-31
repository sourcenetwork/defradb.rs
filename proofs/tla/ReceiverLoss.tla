---------------------------- MODULE ReceiverLoss ----------------------------
\* A publisher sends an event while the reader's only slot is full.
\* The reader may already have taken the receiver or may take it later.
\* Either way the lost event must be counted once, even if overflow closes
\* the queue. Taking the receiver must not make it forget the loss.
\* Rust: crates/foundation/events/src/subscription.rs
\* `into_receiver`, `dropped_count`, `check_and_reset_dropped`
\* Rust: crates/foundation/events/src/channel_bus.rs
\* `record_overflow`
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
\* Reset reports the one lost event, leaves no losses pending and respects the choice to close on overflow.
INV_Loss == phase = "done" => observed = 1 /\ losses = 0 /\ closed = stop \* Check both handoff orders after reset.
Spec == Init /\ [][Next]_vars                            \* Stuttering preserves the shared observation.
=============================================================================
