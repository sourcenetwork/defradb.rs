---- MODULE GroupedSumJsonBoundary ----
\* Model rendering after accumulation, not the sum or arbitrary integer
\* accuracy. Float totals are finite binary64 whole values; zero means +0.0.
\* Fractions and negative zero totals are out of scope.
\* The declared-Float and rounded-Int cases also bind top-level SUM rendering:
\* crates/engine/query/src/sagax_bridge/exec.rs (format_top_level_aggregate)
\* uses this half-open narrowing rule, with an empty total rendered as signed zero.
\* Volcano's stored field kind flows from crates/engine/query/src/planner/aggregates.rs
\* (Planner::add_aggregate_nodes) to crates/engine/query/src/plan/aggregate/node.rs
\* (AggregateOp::init_accumulator_as). In crates/engine/query/src/plan/aggregate/sum.rs,
\* SumOp::accumulate records float inputs and SumOp::finalize passes that flag to SumOp::sum_to_json.
\* The shorthand simple path gets the kind from crates/engine/query/src/runner/plan_aggregates.rs (add_aggregate_nodes).
\* Sagax grouped output from crates/engine/query/src/sagax_bridge/lower.rs (lower_group_by)
\* uses crates/engine/query/src/sagax_bridge/exec.rs (f64_to_defradb_json): its float flag
\* tests the total's fraction or negative zero, so it is false for every modeled Float total.
\* Both engines keep a lone Int64 MAX exact. RoundedIntMax models the rounding
\* that would occur if the source kind were ignored and it were cast to Float.
EXTENDS Integers

CONSTANTS StrictUpperBound, RespectLowerBound, RespectSourceKind, RespectObservedFloat

\* TLC ranks preserve ordering at the limits without needing 64-bit integers.
\* Rank -4 is the binary64 predecessor of -2^63, i.e. -2^63 - 2048.
\* Rank 3 is 2^63; rank 2 is i64::MAX (a saturation result, not a binary64
\* input); rank 1 is the binary64 predecessor, 2^63 - 1024.
Edge == 3
Totals == {-Edge - 1, -Edge, 0, Edge - 2, Edge, Edge + 1}
\* "declared Float" has no observed float input; the unsigned projection of
\* 2^63 also counts as whole. "observed float" covers inputs represented by a
\* float token (including out-of-range whole floats and fractional values).
\* Volcano can retain that token even if the total is a whole number.
FloatGroups == [source : {"declared Float", "observed float"}, total : Totals]
RoundedIntMax == [source |-> "Int64 MAX", total |-> Edge]
Executors == {"Volcano", "Sagax"}

Token(form, n) == [form |-> form, value |-> n]
RenderNarrowableFloat(n) ==
    IF (RespectLowerBound => -Edge <= n) /\ (n < Edge \/ (~StrictUpperBound /\ n = Edge))
    THEN Token("signed", IF n < -Edge THEN -Edge ELSE IF n = Edge THEN Edge - 1 ELSE n)
    ELSE Token("float", n)

Render(executor, group) ==
    CASE group = RoundedIntMax /\ RespectSourceKind -> Token("signed", Edge - 1)
      [] executor = "Volcano" /\ group.source = "observed float" /\ RespectObservedFloat
          -> Token("float", group.total)
      [] OTHER -> RenderNarrowableFloat(group.total)

Pending == [executor \in Executors |-> Token("not rendered", 0)]
VARIABLES group, output
Init == /\ group \in (FloatGroups \cup {RoundedIntMax})
        /\ output = Pending
Next == /\ output = Pending
        /\ output' = [executor \in Executors |-> Render(executor, group)]
        /\ UNCHANGED group
Spec == Init /\ [][Next]_<<group, output>>

INV_GroupedSumExactValue ==
    (output # Pending /\ group \in FloatGroups) =>
        \A executor \in Executors : output[executor].value = group.total
INV_GroupedSumSignedRange ==
    (output # Pending /\ group \in FloatGroups) =>
        LET form == IF -Edge <= group.total /\ group.total < Edge THEN "signed" ELSE "float"
        IN  /\ output["Sagax"].form = form
            /\ (group.source = "declared Float" => output["Volcano"].form = form)
INV_VolcanoObservedFloatStaysFloat ==
    (output # Pending /\ group.source = "observed float") =>
        output["Volcano"] = Token("float", group.total)
INV_RoundedIntMaxStaysSigned ==
    (output # Pending /\ group = RoundedIntMax) =>
        \A executor \in Executors : output[executor] = Token("signed", Edge - 1)
====
