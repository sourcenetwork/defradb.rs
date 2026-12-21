---- MODULE PgHavingEquality ----
\* A SQL client asks which groups have a particular aggregate value, or
\* which groups have a different one. A tiny difference still separates
\* two groups. The old tolerance could both hide and invent matches.
\* Rust: crates/database/pg-compat/src/handler/query_aggregate.rs evaluate_single_having
\* The aggregate is already computed at this boundary.
EXTENDS Naturals

\* Use natural-number distances from the target zero to stand in for a
\* same, near, at-epsilon, or farther computed value. This does not model
\* floating-point rounding or how the aggregate is computed.
\* Each mode runs the exact rule or brings back one old comparison.
CONSTANT Mode

\* Each state is a choice of aggregate distance and SQL operator.
VARIABLES distance, operator

\* Cover every relevant distance when epsilon is represented by two.
Init == /\ distance \in 0..3
        \* The client uses either equality or inequality.
        /\ operator \in {"equal", "different"}

\* A comparison is a pure decision, so there is nothing more to do.
Next == UNCHANGED <<distance, operator>>

\* Decide whether the query keeps the group at the chosen distance.
Keeps == IF operator = "equal"
         \* Old equality accepted distinct aggregates inside the band.
         THEN IF Mode = "old-equality" THEN distance < 2 ELSE distance = 0
         \* Old inequality dropped distinct aggregates at or inside the band.
         ELSE IF Mode = "old-inequality" THEN distance > 2 ELSE distance # 0

\* Equality keeps the group if and only if its aggregate equals the target.
INV_ExactEquality == operator = "equal" => (Keeps <=> distance = 0)

\* Inequality keeps the group if and only if its aggregate differs.
INV_ExactInequality == operator = "different" => (Keeps <=> distance # 0)
====
