------------------------- MODULE VectorGlobalInput -------------------------
\* Rust: crates/engine/query/src/planner/builder/mod.rs plan_with_index_info
\* Rust: crates/engine/query/src/planner/builder/groupby.rs is_global_aggregate, apply_groupby_ordering_limit
\* A reader asks for one answer ordered by similarity. If that answer is
\* a total, the planner must send every row to the calculator, not just
\* the nearest item. A plain page should still get the fast indexed scan.
EXTENDS Naturals, Sequences  \* We count rows and take the first few.
CONSTANT Mode  \* Each red run changes a single routing decision.
VARIABLES indexed, globals, k,  \* Is there an index? How many summaries? How big a page?
          step, input, total, count  \* What stage are we at, what rows arrived and what was computed?
vars == <<indexed, globals, k, step, input, total, count>>  \* One complete snapshot.
Rows == <<10, 20, 30>>  \* All amounts in nearest-first order.

\* Try every page size, with no summary, one summary, or two sharing an input.
Init == /\ indexed \in BOOLEAN /\ globals \in 0..2 /\ k \in 1..3  \* Include scans with no index.
        /\ input = <<>> /\ step = "scan" /\ total = 0 /\ count = 0  \* Nothing read yet.
\* Route means the scan may stop at the end of the requested page.
Route == indexed /\ IF globals = 0 THEN Mode # "LosePage"  \* Only the LosePage bug disables a plain indexed page.
                    ELSE IF globals = 1 THEN Mode = "Single" ELSE Mode = "Shared"  \* Only a bug pages a summary.

\* First the planner supplies the calculator's rows. A prime means "after this step".
Scan == /\ step = "scan" /\ step' = "reduce"  \* Move from reading to calculating.
        /\ input' = IF Route THEN SubSeq(Rows, 1, k) ELSE Rows  \* Read a prefix or the entire list.
        /\ UNCHANGED <<indexed, globals, k, total, count>>  \* No calculation yet.
\* Then measure what actually arrived, without fetching missing items.
Reduce == /\ step = "reduce" /\ step' = "done"  \* Finish after this step.
          /\ count' = Len(input)  \* Count the rows delivered by the scan.
          /\ total' = input[1] + (IF Len(input) >= 2 THEN input[2] ELSE 0)  \* One or two amounts so far.
                              + (IF Len(input) >= 3 THEN input[3] ELSE 0)  \* Include the third if present.
          /\ UNCHANGED <<indexed, globals, k, input>>  \* No changes to the request or input.
Next == Scan \/ Reduce  \* Only the action matching the current stage can run.

\* Every summary must see all three amounts. An ordinary indexed page should read only its prefix.
INV_Input == step = "done" => IF globals > 0 THEN count = 3 /\ total = 60  \* Check against the original data.
                               ELSE ~indexed \/ input = SubSeq(Rows, 1, k)  \* No early-stop promise without an index.
Spec == Init /\ [][Next]_vars  \* Try every request and follow the two stages.
================================================================================
