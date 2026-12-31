---------------------------- MODULE KeySnapshot ----------------------------
\* A router picks a peer while the monitor changes the second peer's health.
\* It must never count one list and index another, falling back to a stalled owner.
\* Rust: crates/foundation/workers/src/pool/routing.rs PoolShared::key_worker, fallback
EXTENDS Naturals, Sequences                                     \* The caller supplies a stable order of worker numbers.
CONSTANT Fault                                                  \* Break one eligibility or index decision.
VARIABLES phase, before, after, high, seen, chosen               \* Two observations and the router's saved candidates.
vars == <<phase,before,after,high,seen,chosen>>                  \* The home is worker zero and stays stuck.
Lists == {<<>>, <<1>>, <<2>>, <<1,2>>}                          \* Healthy node-local peers in index order.
Index(xs) == IF high /\ Len(xs) = 2 THEN 2 ELSE 1               \* The two hash halves distinguish the two ordinals.
Init == /\ phase = "read" /\ seen = <<>> /\ chosen = 0          \* No worker chosen yet.
        /\ before \in Lists /\ after \in Lists /\ high \in BOOLEAN \* The monitor may remove or add either peer.
Read == /\ phase = "read" /\ phase' = "choose"                 \* Observe the eligible peers once.
        /\ seen' = before                                       \* Preserve both their indices and their order.
        /\ UNCHANGED <<before,after,high,chosen>>                \* Nothing has been routed yet.
Choose == /\ phase = "choose" /\ phase' = "done"                \* The monitor can have advanced by now.
          /\ LET xs == IF Fault = "again" THEN after ELSE seen  \* Rereading can shrink the list.
                 i == IF Fault = "first" THEN 1 ELSE Index(seen) \* Stable hash against the observed count.
             IN chosen' = IF i <= Len(xs) THEN xs[i] ELSE IF Fault = "foreign" THEN 3 ELSE 0 \* The home is the last resort.
          /\ UNCHANGED <<before,after,high,seen>>                \* Choices do not alter worker health.
Next == Read \/ Choose                                           \* One submission makes one decision.
\* The original eligible list alone must determine the chosen worker.
INV_Peer == phase = "done" => chosen = (IF before = <<>> THEN 0 ELSE before[Index(before)]) \* An observed peer wins whenever one exists.
Spec == Init /\ [][Next]_vars                                    \* Waiting between the two steps cannot change the selection.
=============================================================================
