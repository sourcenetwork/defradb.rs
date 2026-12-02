------------------------- MODULE ExplainPrediction -------------------------
\* Story: a client asks for an explain prediction of a request that reads
\* several scans (top-level selects, a select and its relation child, CID
\* selections of a branchable collection).
\* The node visits the scans one at a time. For each it picks the source the
\* planner would read (an index when one serves the scan, the named points
\* for a document's CID, the collection otherwise, a collection CID
\* included), counts that source's rows up to the probe cap, and adds the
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
\* predict_query_with_vars, predict_scan, reads_collection_state,
\* predict_index_scan, point_prediction, Prediction::merge.
EXTENDS Naturals, FiniteSets

\* The request reads four scans: "plain", a collection scan; "indexed",
\* which an index serves; "doccid", a document's CID on a branchable
\* collection; and "collcid", a collection CID of that collection. PlainRows
\* is the collection count; IndexedIndexRows and IndexedPlanRows are the
\* indexed scan's index-entry and collection counts; DocCidPoints is the
\* number of unique document CIDs requested. PredictionCap is the probe cap.
\* CidByBlock off plants a bug that predicts every CID of a branchable
\* collection as a collection scan instead of telling the two blocks apart.
\* BudgetExhausted says the plain scan's probe passed more deleted keys than
\* its budget of four per counted row, so the code reports the cap for it;
\* UseBudget off plants a bug that reports the live count anyway. A point read
\* is bounded only when it names more points than the cap; PointStrict off
\* plants a bug that also flags exactly the cap. UseCap off plants a bug
\* that skips the cap; RightSource off plants a bug that reads the collection
\* count for the indexed scan; FlagPerScan off plants a bug that sets bounded
\* from the request total instead of from any one scan.
CONSTANTS PlainRows, IndexedIndexRows, IndexedPlanRows, DocCidPoints, PredictionCap, UseCap,
          RightSource, FlagPerScan, CidByBlock, BudgetExhausted, UseBudget, PointStrict

\* The counts are naturals and the switches booleans.
ASSUME {PlainRows, IndexedIndexRows, IndexedPlanRows, DocCidPoints, PredictionCap} \subseteq Nat
ASSUME UseCap \in BOOLEAN /\ RightSource \in BOOLEAN /\ FlagPerScan \in BOOLEAN
ASSUME CidByBlock \in BOOLEAN /\ BudgetExhausted \in BOOLEAN /\ UseBudget \in BOOLEAN
ASSUME PointStrict \in BOOLEAN

\* The request's scans.
Scans == {"plain", "indexed", "doccid", "collcid"}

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
\* What the plain scan's probe counts: the live rows, or the cap when the
\* deleted keys exhausted its budget.
PlainCount == IF BudgetExhausted THEN PredictionCap ELSE PlainRows

TrueRows(s) == CASE s = "indexed" -> IndexedIndexRows
                [] s = "doccid" -> DocCidPoints
                [] s = "plain" -> PlainCount
                [] OTHER -> PlainRows

\* The collection count of scan s.
CollectionRows(s) == IF s = "indexed" THEN IndexedPlanRows ELSE TrueRows(s)

\* The count the code reads for scan s: with RightSource off it takes the
\* collection count even where an index serves the scan; with CidByBlock off
\* it takes the collection count for a document's CID.
SourceRows(s) == CASE s = "doccid" /\ ~CidByBlock -> PlainRows
                  [] s = "plain" /\ ~UseBudget -> PlainRows
                  [] RightSource -> TrueRows(s)
                  [] OTHER -> CollectionRows(s)

\* The count the code reports for scan s, capped unless UseCap is off.
Estimate(s) == IF UseCap THEN Cap(SourceRows(s)) ELSE SourceRows(s)

\* Whether the code flags scan s as stopped at the cap: a point read when it
\* names more points than the cap (with PointStrict off, at the cap too), any
\* other scan when its count reaches the cap.
Flags(s) == IF s = "doccid" /\ PointStrict
            THEN DocCidPoints > PredictionCap
            ELSE Estimate(s) >= PredictionCap

\* Whether scan s really stopped at the cap: a point read names more points
\* than the cap, any other scan reaches it.
Stopped(s) == IF s = "doccid"
              THEN DocCidPoints > PredictionCap
              ELSE Cap(TrueRows(s)) >= PredictionCap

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
                THEN bounded \/ Flags(s)
                ELSE total + Estimate(s) >= PredictionCap

\* Scans are predicted in any order.
Next == \E s \in Scans : Predict(s)

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Promise: no single scan reports more rows than the cap.
INV_ScanBounded == \A s \in DOMAIN reported : reported[s] <= PredictionCap

\* Promise: each scan reports the capped count of the source the planner reads.
INV_SourceMatches == \A s \in DOMAIN reported : reported[s] = Cap(TrueRows(s))

\* Promise: bounded is set exactly when some predicted scan stopped at the cap.
INV_BoundedFlag ==
  bounded = (\E s \in DOMAIN reported : Stopped(s))
=============================================================================
