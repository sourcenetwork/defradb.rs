--------------------------- MODULE EdgeReservation ---------------------------
\* A worker pool may share busy worker CPUs, but not a network owner’s cores.
\* It must never seat workers or background work on reserved CPUs, accept a
\* stale plan after an edge races it, block pool sharing, or retain a dropped reservation.
\* Rust: crates/foundation/workers/src/placement/reserve.rs reserve, shared
EXTENDS Naturals, FiniteSets                                          \* An eight CPU example with two reserved cores.
CONSTANT Fault                                                         \* Break one reservation rule.
VARIABLES phase, late, edge, candidate, workers, spare                 \* The planned seats and the final masks.
vars == <<phase, late, edge, candidate, workers, spare>>               \* Hold the network until the worker plan is observed.
All == 0..7                                                           \* One hardware thread per core.
Net == {6,7}                                                          \* The network takes two whole cores.
Busy == {0,1}                                                         \* A worker pool already owns shareable CPUs.
Init == /\ phase = "plan" /\ late \in BOOLEAN                         \* The network may race the worker planner.
        /\ edge = {} /\ candidate = {} /\ workers = {} /\ spare = {} \* No masks installed yet.
Plan == /\ phase = "plan" /\ phase' = "claim" /\ edge' = Net         \* The network wins before the final claim.
        /\ candidate' = IF late THEN All ELSE All \ Net                \* A late owner makes a once-valid snapshot stale.
        /\ UNCHANGED <<late,workers,spare>>                             \* Planning reserves no workers.
Claim == /\ phase = "claim" /\ phase' = "check"                      \* Install only the plan the ledger permits.
         /\ workers' = IF Fault = "worker" THEN All ELSE IF Fault = "race" THEN candidate \* Reject overlap even on a race.
                        ELSE IF Fault = "share" THEN All \ (edge \cup Busy) ELSE All \ edge \* Pools may still share.
         /\ spare' = IF Fault = "spare" THEN {7} ELSE {0}              \* Keep background masks off the network too.
         /\ UNCHANGED <<late,edge,candidate>>                           \* Both reservations coexist.
Release == /\ phase = "check" /\ phase' = "done"                     \* Return the network reservation.
           /\ edge' = IF Fault = "leak" THEN edge ELSE {}              \* Both cores become shareable again.
           /\ UNCHANGED <<late,candidate,workers,spare>>                \* Other worker holds survive.
Next == Plan \/ Claim \/ Release                                        \* Observe setup, sharing and release separately.
\* Every installed mask must respect the live network hold without excluding ordinary pools.
INV_Reservation == /\ (phase = "check" => /\ (workers \cup spare) \cap edge = {} \* No reserved CPU in either mask.
                                           /\ Cardinality(workers) = 6) \* All six non-network CPUs can be shared.
                   /\ (phase = "done" => All \ edge = All)            \* Dropping the edge restores the entire set.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
