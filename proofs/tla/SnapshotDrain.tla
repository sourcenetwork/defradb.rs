--------------------------- MODULE SnapshotDrain ---------------------------
\* A store waits for a transaction and a scan that can outlive it. The parent
\* may release its slot first. Shutdown must never close with either owner alive,
\* restart the deadline for scans, or miss the last reader releasing its pin.
\* Rust: crates/engine/storage/src/backends/regolith/slots.rs TxnSlots::quiesce
CONSTANT Fault                                                           \* Each red run changes one drain rule.
VARIABLES phase, held, pin, early, expires, result                         \* Follow a parent, a scan and the shared close deadline.
vars == <<phase,held,pin,early,expires,result>>                           \* Observe ownership on each side of the parent release.
Init == /\ phase = "begin" /\ held = TRUE /\ pin = TRUE                 \* The parent and scan both hold the table.
        /\ early \in BOOLEAN /\ expires \in BOOLEAN /\ result = "pending" \* Choose either release order and either deadline outcome.
Begin == /\ phase = "begin" /\ phase' = "slots"                         \* Closing stops new admissions.
         /\ pin' = ~early /\ result' = IF early /\ Fault = "slot" THEN "closed" ELSE "pending" \* No early close with a live transaction.
         /\ UNCHANGED <<held,early,expires>>                              \* The parent still owns a slot.
Discard == /\ phase = "slots" /\ phase' = "pins" /\ held' = FALSE        \* Discard the parent before checking snapshot pins.
           /\ result' = IF ~pin \/ Fault = "scan" THEN "closed" ELSE "pending" \* A surviving scan keeps the engine open.
           /\ UNCHANGED <<pin,early,expires>>                             \* Discarding a parent does not drop its iterator.
Finish == /\ phase = "pins" /\ phase' = "done"                          \* The pin is released or the remaining time runs out.
          /\ pin' = (pin /\ expires)                                      \* Timeouts leave the scan untouched.
          /\ result' = IF pin' THEN IF Fault = "budget" THEN "pending" ELSE "timeout" \* No second deadline for scans.
                       ELSE IF Fault = "wake" THEN "pending" ELSE "closed" \* Unpinned callers finish without another event.
          /\ UNCHANGED <<held,early,expires>>                             \* No new slot is admitted.
Next == Begin \/ Discard \/ Finish                                          \* Check both orders against one shared budget.
\* Success must wait for both kinds of ownership; timeout and release must settle the waiter.
INV_Drain == /\ (result = "closed" => ~held /\ ~pin)                      \* Neither a transaction nor a scan may remain.
             /\ (phase = "done" => result = (IF pin THEN "timeout" ELSE "closed")) \* Do not block a worker needed for release.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
