---- MODULE VectorNormalization ----
\* A writer checks a direction, scales it, then packs it for the index.
\* In crates/foundation/defra-core/src/vector/metric.rs, Metric::has_direction
\* and Metric::prepare must agree even when packing first loses the direction.
EXTENDS Naturals  \* Use integers for squared lengths in units of the cutoff.
CONSTANT PackFirst  \* The broken writer packs before scaling.
VARIABLES supplied, packed, result  \* Two lengths and the writer's decision.
Init == /\ supplied \in 0..2  \* Below, at or above the cutoff.
        /\ packed \in 0..2  \* Rounding can change the decision.
        /\ result = "waiting"  \* Nothing stored yet.
Next == /\ result = "waiting"  \* Write just once.
        /\ UNCHANGED <<supplied, packed>>  \* Keep the evidence.
        /\ result' = IF supplied < 1 THEN "omit"  \* No direction.
                      ELSE IF PackFirst /\ packed < 1 THEN "raw"  \* Lost scaling.
                      ELSE "scaled"  \* Scale before packing.
\* No admitted vector may be stored at its original magnitude.
ScaledWhenAdmitted == supplied >= 1 => result # "raw"  \* Never skip scaling.
====
