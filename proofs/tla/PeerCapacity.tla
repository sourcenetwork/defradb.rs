--------------------------- MODULE PeerCapacity ----------------------------
\* A monitor moves a job off a stuck worker. Peer one is lighter but can lack bytes.
\* It must never strand unkeyed work with room elsewhere, split a key or lose a permit.
\* Rust: crates/foundation/workers/src/pool/routing.rs PoolShared::reroute
EXTENDS Naturals                                                \* Count moves and admissions.
CONSTANT Fault                                                 \* Remove one routing guard.
VARIABLES phase, kind, light, other, owner, held, moved          \* One source and two healthy peers on its node.
vars == <<phase,kind,light,other,owner,held,moved>>             \* The job and its one outstanding admission.
Init == /\ phase = "queued" /\ kind \in {"free","key","bound"} \* A bound job is not eligible for transfer.
        /\ light \in BOOLEAN /\ other \in BOOLEAN                \* True means enough bytes and an item slot.
        /\ owner = 0 /\ held = {0} /\ moved = 0                  \* The source has the only charge.
Try == /\ phase = "queued" /\ phase' = "tried"                 \* Respect the preferred candidate first.
       /\ owner' = IF kind = "bound" THEN 0 ELSE IF light THEN 1 ELSE IF other /\ (kind = "free" \/ Fault = "split") /\ Fault # "skip" THEN 2 ELSE 0 \* A refused key cannot use peer two.
       /\ UNCHANGED <<kind,light,other,held,moved>>             \* Do not release the source on refusal.
Finish == /\ phase = "tried" /\ phase' = "done"                \* Replace the source permit after successful admission.
          /\ held' = IF owner = 0 /\ Fault = "lose" THEN {} ELSE IF Fault = "twice" THEN held \cup {owner} ELSE {owner} \* One charge follows the job.
          /\ moved' = IF owner = 0 THEN 0 ELSE 1                \* Only a real transfer is counted.
          /\ UNCHANGED <<kind,light,other,owner>>               \* The chosen job remains the same.
Next == Try \/ Finish                                           \* A single scan finishes the decision.
\* A movable job must use the first permitted opening and retain exactly one admission.
INV_Move == phase = "done" =>                                  \* Inspect the outcome after this scan.
    /\ owner = (IF kind = "bound" THEN 0 ELSE IF light THEN 1 ELSE IF kind = "free" /\ other THEN 2 ELSE 0) \* A key stays put if its fallback refuses.
    /\ held = {owner} /\ moved = (IF owner = 0 THEN 0 ELSE 1)   \* No lost or duplicate charge.
Spec == Init /\ [][Next]_vars                                    \* Waiting between monitor steps is harmless.
=============================================================================
