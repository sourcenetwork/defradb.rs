------------------------------ MODULE MixedBound ------------------------------
\* A reader asks for rows on one side of a limit. Two neighboring integers
\* can look equal after rounding, so the index could return the wrong rows.
\* It must decide from the true order, even when the row and limit trade places.
\* Rust: crates/engine/storage/src/index/matcher/mod.rs
\* `compare_integer_float`, `GtMatcher`, `LtMatcher`
EXTENDS Integers                                         \* Signed rows, strict and inclusive cuts.
CONSTANT Fault                                           \* Disturb one comparison rule at a time.
VARIABLES row, cut, flip, direction, inclusive, matched, phase \* One matcher invocation.
vars == <<row, cut, flip, direction, inclusive, matched, phase>> \* All checked state.
Init == /\ row \in {-5, -4, 0, 4, 5}                     \* Neighbors outside the exact grid.
        /\ cut \in {-4, 0, 4, 99}                     \* 99 stands for NaN, not a numeric bound.
        /\ flip \in BOOLEAN /\ direction \in {-1, 1}       \* Exchange operands; test less and greater.
        /\ inclusive \in BOOLEAN /\ matched = FALSE       \* Test both strictness modes.
        /\ phase = "compare"                             \* No predicate evaluated yet.
Rounded == IF row = -5 THEN -4 ELSE IF row = 5 THEN 4 ELSE row \* Simulate a lost low bit.
Accept(diff) == diff > 0 \/ (inclusive /\ diff = 0)      \* Inclusive alone accepts equality.
Sign == IF flip THEN -direction ELSE direction           \* Reverse for float rows.
Chosen == IF Rounded = cut /\ Fault # "round" THEN row ELSE Rounded \* Refine ties only.
Next == /\ phase = "compare"                             \* Compare before deciding membership.
        /\ matched' = IF cut = 99 THEN Fault = "nan" \* Unordered never satisfies a range.
                      ELSE Accept((IF Fault = "flip" THEN direction ELSE Sign) * (Chosen - cut)) \* Forgetting to reverse the sign checks the wrong side.
        /\ phase' = "done"                               \* One answer for this call.
        /\ UNCHANGED <<row, cut, flip, direction, inclusive>> \* No mutation of either operand.
\* Promise: Each range decision must match the exact comparison, and NaN must never match.
INV_Match == phase = "done" =>                           \* Compare only after the matcher answers.
    matched = (IF cut = 99 THEN FALSE ELSE Accept(Sign * (row - cut))) \* Use the original row, not its rounded value.
Spec == Init /\ [][Next]_vars                             \* Stuttering does not change an answer.
=============================================================================
