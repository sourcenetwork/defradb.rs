--------------------------- MODULE LateReceipt ---------------------------
\* The event drainer receives a receipt before or after the events.
\* It must never leak a settled slot in either order, release one while hooks
\* are running, or lose or repeat an event when the slot is removed.
\* Rust: crates/engine/storage/src/backends/regolith/event_order.rs Drainer::apply_life, Drainer::complete, Drainer::forget
EXTENDS Naturals                                                   \* Count deliveries for one token.
CONSTANT Fault                                                     \* Break one drainer rule.
VARIABLES phase, late, hooks, stored, sent                          \* Arrival order, outstanding hooks and observations.
vars == <<phase, late, hooks, stored, sent>>                        \* A stored slot belongs to this token alone.
Init == /\ phase = "begin" /\ late \in BOOLEAN /\ hooks \in BOOLEAN \* Consider both orders, with or without hooks.
        /\ stored = TRUE /\ sent = 0                               \* Begin reserves a slot and dispatches nothing.
First == /\ phase = "begin" /\ phase' = IF late THEN "attached" ELSE "received" \* Only one half is available.
         /\ UNCHANGED <<late, hooks, stored, sent>>                 \* Wait for the other half.
Last == /\ phase \in {"attached", "received"}                     \* The missing message arrives.
        /\ phase' = IF hooks THEN "running" ELSE "done"            \* Hooks must finish before dispatch.
        /\ stored' = IF hooks THEN Fault # "early"                 \* No hook may be forgotten.
                     ELSE IF late THEN Fault = "late" ELSE Fault = "attach" \* Both final arrivals clean up.
        /\ sent' = IF hooks \/ Fault = "lost" THEN 0 ELSE IF Fault = "twice" THEN 2 ELSE 1 \* Dispatch once.
        /\ UNCHANGED <<late, hooks>>                                \* Preserve the original ordering and obligation.
Finish == /\ phase = "running" /\ phase' = "done"                  \* HooksDone arrives after both halves.
          /\ stored' = (Fault = "hooks") /\ sent' = sent + 1        \* Release the last holder and deliver the event.
          /\ UNCHANGED <<late, hooks>>                              \* No new token is created.
Next == First \/ Last \/ Finish                                     \* One deliberate drain per message.
\* A slot must exist exactly until the event can be dispatched once.
INV_Slot == /\ stored = (phase # "done")                           \* Finished tokens cannot accumulate.
            /\ sent = (IF phase = "done" THEN 1 ELSE 0)            \* Cleanup must neither discard nor duplicate delivery.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
