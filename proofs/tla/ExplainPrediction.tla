------------------------- MODULE ExplainPrediction -------------------------
\* Story: a client asks for an explain prediction. The node may inspect plan and
\* index statistics, but it must not run the plan. Its reported row count is the
\* selected scan's rows, capped at the prediction budget.
\*
\* Rust: crates/engine/query/src/runner/explain/predict.rs
\* predict_query_with_vars, predict_index_scan, predict_collection_scan.
EXTENDS Naturals
\* Source chooses which scan supplies the row estimate. PlanRows and IndexRows
\* are the complete counts. PredictionCap is the largest reported count.
\* ExecuteDuringPredict plants the bug where prediction runs the query.
\* UseCap plants the bug where the estimate ignores the prediction budget.
CONSTANTS Source, PlanRows, IndexRows, PredictionCap, ExecuteDuringPredict, UseCap
\* rowsScanned is the reported row count; executed says whether the plan ran.
VARIABLES rowsScanned, executed, done
\* Every changing variable.
vars == <<rowsScanned, executed, done>>
\* Before treating the request as an explain, nothing has run and no row has
\* been reported.
Init == /\ rowsScanned = 0
        /\ executed = FALSE
        /\ done = FALSE
\* Cap keeps a count no larger than the prediction budget.
Cap(n) == IF n < PredictionCap THEN n ELSE PredictionCap
\* Estimate chooses the index count when the source is "index", otherwise the
\* plan count, then applies the cap when the cap guard is enabled.
Estimate == IF Source = "index"
            THEN IF UseCap THEN Cap(IndexRows) ELSE IndexRows
            ELSE IF UseCap THEN Cap(PlanRows) ELSE PlanRows
\* Predict produces a plan explanation and a row estimate without running the
\* plan unless the broken execution knob is on.
Predict == /\ done = FALSE
           /\ rowsScanned' = Estimate
           /\ executed' = ExecuteDuringPredict
           /\ done' = TRUE
\* Predict is the only action.
Next == Predict
\* The system starts before prediction and may stutter after it.
Spec == Init /\ [][Next]_vars
\* Prediction never runs the request.
INV_NoExecution == done => executed = FALSE
\* Prediction reports no more than the configured probe budget.
INV_RowsBounded == done => rowsScanned <= PredictionCap
=============================================================================
