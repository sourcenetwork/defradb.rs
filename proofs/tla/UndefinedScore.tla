-------------------------- MODULE UndefinedScore -----------------------------
\* Rust: crates/foundation/defra-core/src/vector/metric.rs, Metric::similarity.
\* The kernel works on the common prefix. Its result may be unordered even
\* if each input element is individually an ordered floating-point value.
EXTENDS Integers                                            \* Signed finite representatives.
CONSTANT Fault                                              \* One broken metric decision.
VARIABLES phase, metric, kernel, undefined, score                         \* Metric, raw value and returned rank.
vars == <<phase, metric, kernel, undefined, score>>                      \* Complete state.
Init == /\ phase = "score" /\ metric \in {"dot", "euclidean"} \* Both unbounded metrics.
        /\ kernel \in IF metric = "dot" THEN {-2, 0, 2} ELSE {0, 1, 4} \* Representative kernel results.
        /\ undefined \in BOOLEAN                             \* Keep an unordered result separate from numeric values.
        /\ score = 0                                   \* Not published yet.
Finite == IF metric = "dot" THEN kernel ELSE -kernel          \* Larger is nearer.
Next == /\ phase = "score" /\ phase' = "done"                \* Resolve a single score.
        /\ score' = IF undefined                        \* An undefined comparison has no numeric order.
                    THEN IF Fault = metric THEN 0 ELSE -5 \* The last rank lies below all finite representatives.
                    ELSE IF Fault = "sign" THEN -Finite ELSE Finite \* Preserve the defined score.
        /\ UNCHANGED <<metric, kernel, undefined>>                       \* Keep the comparison for checking.
\* Both metrics return the last rank for unordered kernels and preserve the precise signed finite result otherwise.
INV_Score == phase = "done" => IF undefined THEN score < -4 ELSE score = Finite \* No unordered score escapes.
Spec == Init /\ [][Next]_vars                                \* Allow completed states to stutter.
=============================================================================
