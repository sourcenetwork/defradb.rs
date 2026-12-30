--------------------------- MODULE DocumentRefill ---------------------------
\* A lens receives another document after processing a costly first row.
\* Allocation belongs to the incoming row, not the prior one. The first end
\* marker grants one final allowance; asking again must not renew it.
\* Rust: crates/foundation/lens/src/engine/call/host.rs
\* `next`
EXTENDS Naturals                                                  \* Use small fuel units to compare exact boundaries.
CONSTANT Fault                                                     \* Change one step of budget accounting.
VARIABLES phase, kind, cost, left, result                           \* Observe allocation and later guest work separately.
vars == <<phase, kind, cost, left, result>>                         \* Keep the input kind and the work it requests.
Limit == 10                                                        \* A full per-document allowance.
Prior == 4                                                         \* The preceding computation used six units.
Allocation == 6                                                    \* Its successor needs six units just to allocate.
Fresh == kind # "again"                                           \* Grant fuel for a new row or the first end marker.
Init == /\ phase = "take" /\ result = "waiting" /\ left = Prior     \* A previous record has already run.
        /\ kind \in {"row", "end", "again"} /\ cost \in {4, 5}      \* Fit exactly or cross the fresh limit by one.
Take == /\ phase = "take" /\ phase' = "allocate"                   \* Receive bytes before calling the guest allocator.
        /\ left' = IF Fault = kind \/ Fault = "late" THEN Prior      \* A missed refill makes a valid input fail.
                   ELSE IF Fresh \/ Fault = "repeat" THEN Limit ELSE Prior \* Repeated ends share the remaining budget.
        /\ UNCHANGED <<kind, cost, result>>                         \* No work has been charged yet.
Allocate == /\ phase = "allocate" /\ phase' = "run"                \* Allocation is part of this document’s work.
            /\ result' = IF left < Allocation THEN "fuel" ELSE "ready" \* Stop when the allowance cannot cover allocation.
            /\ left' = IF Fault = "free" THEN Limit ELSE left - Allocation \* Never grant a second refill after allocating.
            /\ UNCHANGED <<kind, cost>>                              \* Keep the requested work unchanged.
Run == /\ phase = "run" /\ phase' = "done"                        \* Finish processing the received record.
       /\ result' = IF result = "ready" /\ left >= cost THEN "ok" ELSE "fuel" \* Charge the guest from the remaining fuel.
       /\ UNCHANGED <<kind, cost, left>>                            \* Only the result is observed.
Next == Take \/ Allocate \/ Run                                      \* The order of the three actions determines the outcome.
\* An incoming record gets its own budget, not the prior remainder or two fresh allowances.
INV_Budget == phase = "done" =>                                    \* Check the reported result of the full call.
    result = IF Fresh /\ Allocation + cost <= Limit THEN "ok" ELSE "fuel" \* The second end has too little left to allocate.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
