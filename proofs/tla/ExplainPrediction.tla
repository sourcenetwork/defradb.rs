------------------------- MODULE ExplainPrediction -------------------------
\* Story: a client asks for an explain prediction of a request that reads
\* several scans (two top-level selects, a select and its relation child).
\* The node visits the scans one at a time. For each it picks the source the
\* planner would read (an index when one serves the scan, the collection
\* otherwise), counts that source's rows up to the probe cap, and adds the
\* count to the request's totals. `bounded` records that some scan stopped at
\* the cap.
\*
\* What must never happen: one scan reports more than the cap, a scan reports
\* the count of a source the planner would not read, or `bounded` disagrees
\* with whether some scan reached the cap. The request total is a sum, so it
\* may pass the cap; that is not a fault.
\*
\* A `_commits` or encrypted selection is no scan here: it has no estimate,
\* adds zero counts and sets bounded on its own (predict_select).
\*
\* That prediction never runs the request is a property of the code path (it
\* calls no executor) and is checked by the testo scenario
\* explain::predict::mutation::mutation_is_not_applied, not by this model.
\*
\* Rust: crates/engine/query/src/runner/explain/predict.rs
\* predict_query_with_vars, predict_scan, predict_index_scan, Prediction::merge.
EXTENDS Naturals, FiniteSets

\* The request reads two scans: "plain", a collection scan, and "indexed",
\* which an index serves. PlainRows is the plain scan's collection count;
\* IndexedIndexRows and IndexedPlanRows are the indexed scan's index-entry and
\* collection counts. PredictionCap is the probe cap. UseCap off plants a bug
\* that skips the cap; RightSource off plants a bug that reads the collection
\* count for the indexed scan; FlagPerScan off plants a bug that sets bounded
\* from the request total instead of from any one scan.
CONSTANTS PlainRows, IndexedIndexRows, IndexedPlanRows, PredictionCap, UseCap, RightSource,
          FlagPerScan

\* The counts are naturals and the switches booleans.
ASSUME {PlainRows, IndexedIndexRows, IndexedPlanRows, PredictionCap} \subseteq Nat
ASSUME UseCap \in BOOLEAN /\ RightSource \in BOOLEAN /\ FlagPerScan \in BOOLEAN

\* The request's scans.
Scans == {"plain", "indexed"}

VARIABLES
  \* The scans not yet predicted.
  pending,
  \* The count each predicted scan reported.
  reported,
  \* The request's summed row count.
  total,
  \* Whether some scan stopped at the cap.
  bounded

\* Every variable.
vars == <<pending, reported, total, bounded>>

\* The smaller of a count and the cap.
Cap(n) == IF n < PredictionCap THEN n ELSE PredictionCap

\* The full count of the source the planner reads for scan s.
TrueRows(s) == IF s = "indexed" THEN IndexedIndexRows ELSE PlainRows

\* The collection count of scan s.
CollectionRows(s) == IF s = "indexed" THEN IndexedPlanRows ELSE PlainRows

\* The count the code reads for scan s: with RightSource off it takes the
\* collection count even where an index serves the scan.
SourceRows(s) == IF RightSource THEN TrueRows(s) ELSE CollectionRows(s)

\* The count the code reports for scan s, capped unless UseCap is off.
Estimate(s) == IF UseCap THEN Cap(SourceRows(s)) ELSE SourceRows(s)

\* Nothing predicted yet: every scan pending, empty totals.
Init ==
  /\ pending = Scans
  /\ reported = [s \in {} |-> 0]
  /\ total = 0
  /\ bounded = FALSE

\* Predict one pending scan: record its estimate, add it to the total, and
\* note when it stopped at the cap (with FlagPerScan off: when the running
\* total reached it).
Predict(s) ==
  /\ s \in pending
  /\ pending' = pending \ {s}
  /\ reported' = [x \in (DOMAIN reported) \cup {s} |->
                    IF x = s THEN Estimate(s) ELSE reported[x]]
  /\ total' = total + Estimate(s)
  /\ bounded' = IF FlagPerScan
                THEN bounded \/ Estimate(s) >= PredictionCap
                ELSE total + Estimate(s) >= PredictionCap

\* Scans are predicted in any order.
Next == \E s \in Scans : Predict(s)

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Promise: no single scan reports more rows than the cap.
INV_ScanBounded == \A s \in DOMAIN reported : reported[s] <= PredictionCap

\* Promise: each scan reports the capped count of the source the planner reads.
INV_SourceMatches == \A s \in DOMAIN reported : reported[s] = Cap(TrueRows(s))

\* Promise: bounded is set exactly when some predicted scan reached the cap.
INV_BoundedFlag ==
  bounded = (\E s \in DOMAIN reported : reported[s] >= PredictionCap)
=============================================================================
