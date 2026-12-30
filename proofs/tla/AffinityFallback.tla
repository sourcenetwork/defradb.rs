------------------------- MODULE AffinityFallback ----------------------------
\* Rust: crates/foundation/workers/src/topology/linux.rs, topology;
\* topology/mod.rs, fallback. Model missing sysfs separately from unknown affinity.
EXTENDS Naturals, FiniteSets                                  \* CPU numbers and mask size.
CONSTANT Fault                                                 \* Corrupt one fallback decision.
VARIABLES phase, mask, capacity, allowed, custom, spread          \* Input and the two kinds of placement.
vars == <<phase, mask, capacity, allowed, custom, spread>>        \* Complete state.
Init == /\ phase = "detect" /\ mask \in {{},8..11,{3,9,67}}    \* Unknown, offset and sparse CPU numbers.
        /\ capacity \in {1,2,4}                                 \* Quota or synthetic host size.
        /\ allowed = {} /\ custom = {} /\ spread = {}           \* No seats yet.
Detect == /\ phase = "detect" /\ phase' = "place"              \* No sysfs core descriptions are available.
          /\ allowed' = CASE Fault = "renumber" -> 0..(capacity-1) \* Mistake capacity for identifiers.
                           [] mask = {} -> IF Fault = "empty" THEN {} ELSE 0..(capacity-1) \* No affinity information.
                           [] Fault = "truncate" -> mask \cap 0..(capacity-1) \* Drop high CPU numbers.
                           [] OTHER -> mask                     \* Keep the entire allowed set.
          /\ UNCHANGED <<mask, capacity, custom, spread>>        \* Placement has not run yet.
Place == /\ phase = "place" /\ phase' = "done"                 \* Compute custom and spread seats.
         /\ custom' = IF Fault = "custom" THEN {0,9} ELSE allowed \cap {0,9} \* Restrict a custom mask.
         /\ spread' = IF Fault = "spread" THEN 0..(Cardinality(allowed)-1) ELSE allowed \* One seat per allowed CPU.
         /\ UNCHANGED <<mask, capacity, allowed>>               \* Neither plan rewrites the topology.
Next == Detect \/ Place                                        \* Choose IDs, then place workers.
\* Capacity must never change CPU identity or eliminate an eligible custom seat.
INV_Affinity == phase = "done" =>                             \* Check both plans against the original input.
    /\ spread = (IF mask = {} THEN 0..(capacity-1) ELSE mask)   \* Complete coverage without invented CPUs.
    /\ custom = spread \cap {0,9}                               \* Exactly the permitted custom CPUs remain.
Spec == Init /\ [][Next]_vars                                  \* Allow idle intervals.
=============================================================================
