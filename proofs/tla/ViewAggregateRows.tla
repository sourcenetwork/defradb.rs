------------------------- MODULE ViewAggregateRows -------------------------
\* Rust: crates/engine/query/src/runner/query/select.rs execute_select_attempt
\* Rust: crates/engine/query/src/runner/query/aggregate.rs execute_top_level_aggregate_with_planner
\* Rust: crates/engine/query/src/planner/builder/mod.rs plan_with_index_info
\* Rust: crates/engine/query/src/planner/view_builder.rs build_view_plan
\* Rust: crates/engine/query/src/planner/cached_view_builder.rs build_cached_view_plan
\* One price is added after the first refresh. Query before and after the
\* next refresh, with and without a predicate. A cached view cannot see
\* tomorrow's prices, and a live view cannot read the empty storage prefix.
EXTENDS Naturals, FiniteSets                                  \* The fixture has distinct prices.
CONSTANT Mode                                                 \* One fault per red run.
VARIABLES phase, cached, filtered, source, cache, count, total  \* Rows and their two reductions.
vars == <<phase,cached,filtered,source,cache,count,total>>      \* One reader and one refresh cycle.
Init == /\ phase="write" /\ cached \in BOOLEAN /\ filtered \in BOOLEAN \* Exercise both views.
        /\ source={2,5} /\ cache=source /\ count=0 /\ total=0 \* First refresh finished.
Write == /\ phase="write" /\ phase'="before" /\ source'=source \cup {8} \* Only live rows grow.
         /\ UNCHANGED <<cached,filtered,cache,count,total>>    \* The cache still has two rows.
Choose(rows) == {p \in rows : ~filtered \/ p>3}                \* Preserve the target predicate.
Sum(rows) == (IF 2 \in rows THEN 2 ELSE 0) + (IF 5 \in rows THEN 5 ELSE 0) \* Original prices.
             + (IF 8 \in rows THEN 8 ELSE 0)                  \* Later price, if present.
Visible == IF cached THEN cache ELSE source                   \* Ordinary view query.
Input == CASE Mode="Scan" -> {}                               \* Ordinary document storage is empty.
           [] Mode="Fresh" -> source                         \* Wrong before a cache refresh.
           [] Mode="Stale" -> cache                          \* Wrong for a live query.
           [] OTHER -> Visible                                \* Use the selected plan.
Rows == IF Mode="Ignore" THEN Input ELSE Choose(Input)        \* Filter before measuring.
Read == /\ phase \in {"before","after"}                      \* Measure on both sides of refresh.
        /\ phase'=(IF phase="before" THEN "refresh" ELSE "done") \* Keep answers until checked.
        /\ count'=Cardinality(IF Mode="Count" THEN Input ELSE Rows) \* Count matching rows.
        /\ total'=(IF Mode="Missing" THEN 0 ELSE Sum(Rows))   \* Read the projected measure.
        /\ UNCHANGED <<source,cache,cached,filtered>>          \* Reading does not refresh.
Refresh == /\ phase="refresh" /\ phase'="after" /\ cache'=source \* Publish all three prices.
           /\ UNCHANGED <<source,cached,filtered,count,total>> \* Measure again, independently.
Next == Write \/ Read \/ Refresh                               \* Run both observations.
\* A query and its reductions must agree on the visible filtered rows.
INV_Rows == phase \in {"refresh","done"} =>                   \* Check both returned answers.
            /\ count=Cardinality(Choose(Visible))              \* Count exactly those rows.
            /\ total=Sum(Choose(Visible))                      \* Sum the same prices.
Spec == Init /\ [][Next]_vars                                 \* A finished query may rest.
================================================================================
