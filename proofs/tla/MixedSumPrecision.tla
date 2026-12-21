-------------------------- MODULE MixedSumPrecision --------------------------
(* A SUM sees its list of requested sources before it reads any numbers.
   An Int source offers 2^53, 1, 1, -2^53 in that order. A floating source
   may offer nothing, but its declaration still tells SUM to add those Ints
   as floats. The two 1s round away when added to 2^53 in floating mode;
   changing to floats after that source is too late to lose those two 1s.

   This checks the order of mode selection and offers, not general IEEE
   arithmetic or the Float32 rules for preparing values at each target.
   The executor is crates/engine/query/src/runner/query/relation_aggregate.rs,
   QueryRunner::compute_relation_aggregates. *)

EXTENDS Naturals, Sequences  \* Use counting numbers and ordered lists.

CONSTANT Variant  \* Select the normal executor or the late-choice bug.
VARIABLES targets, nextTarget, mode, residual  \* Track the sources, our position, how we add and what remains.
vars == <<targets, nextTarget, mode, residual>>  \* The four pieces of saved state.

\* Float32 and Float64 sources both require a floating running total.
HasFloat(ts) == \E i \in 1..Len(ts) : ts[i] /= "Int"  \* Look for even one non-Int source in the list.

\* Try an Int source alone and either ordering with either floating kind.
\* The floating source is empty, so only the Int source adds numbers.
Queries == {<<"Int">>} \cup  \* Start with the Int source alone.
           {<<"Int", f>> : f \in {"Float32", "Float64"}} \cup  \* Put either floating kind last.
           {<<f, "Int">> : f \in {"Float32", "Float64"}}  \* Also try each floating kind first.

\* After the large positive and negative values cancel, only the fate of
\* the two small ones matters; avoid representing 2^53 in TLC arithmetic.
Residual(arithmetic) == IF arithmetic = "Float" THEN 0 ELSE 2  \* Floats lose both ones; integers keep both.

\* Before visiting any targets, use their declarations to choose arithmetic.
Init == /\ targets \in Queries  \* Pick one of the source lists.
        /\ nextTarget = 1  \* Start at the first source.
        /\ mode = IF Variant /= "ChooseWhileVisiting" /\ HasFloat(targets)  \* Only the buggy version skips the scan.
                  THEN "Float" ELSE "Int"  \* Start in floating mode if the scan found a floating source.
        /\ residual = 0  \* No numbers have been added yet.

\* Visit the next source in query order. Only the Int source has numbers;
\* the buggy executor does not learn about an empty float source in time.
Visit == /\ nextTarget <= Len(targets)  \* Stop when no sources remain.
         /\ LET target == targets[nextTarget]  \* Read the current source's declared type.
            IN /\ mode' = IF Variant = "ChooseWhileVisiting" /\ target /= "Int"  \* The bug waits to see a floating source.
                          THEN "Float" ELSE mode  \* Switch only in that case; otherwise keep the mode in effect.
               /\ residual' = IF target = "Int" THEN Residual(mode') ELSE residual  \* Empty sources add nothing.
         /\ nextTarget' = nextTarget + 1  \* Move on without revisiting any operand.
         /\ UNCHANGED targets  \* Keep the requested order and types.

Spec == Init /\ [][Visit]_vars  \* Start once, then visit targets or wait.

\* Promise: the Int source's two small additions survive only in an
\* all-Int SUM, even if the floating source is empty or listed last.
INV_TargetPrecisionBeforeOffers ==  \* Check the result against the full list, not just the first source.
    nextTarget > Len(targets) =>  \* Wait until every source has been visited.
        residual = (IF HasFloat(targets) THEN 0 ELSE 2)  \* Any floating source must make both ones round away.
=============================================================================
