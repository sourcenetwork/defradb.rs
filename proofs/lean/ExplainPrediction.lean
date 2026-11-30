/-!
# ExplainPrediction: prediction reports bounded row and fetch estimates

The story, in plain words. A client asks for an explain prediction instead of a
normal query. The node still builds the plan, but it must not run it. For cost,
the node reports how many rows or index entries the selected scan is expected
to read, how many documents and stored fields that implies, and whether the row
count stopped at the probe budget.

Who acts: the explain runner and the storage estimator.

What can happen: a plain collection scan supplies the complete row count, or an
indexed filter supplies the estimated index-entry count. Either count is capped
at the prediction budget.

What must never happen: the prediction reports more rows than the budget, or
derives document or field fetches from a different row count.

Rust owner: crates/engine/query/src/runner/explain/predict.rs
`predict_query_with_vars`, `predict_index_scan`, `predict_collection_scan`.
-/
namespace ExplainPrediction

-- The scan whose count supplies the prediction.
inductive Source where
  -- A collection scan uses the complete row count.
  | scan
  -- An index scan uses the index-entry estimate.
  | index
deriving DecidableEq

-- The smaller of a count and the prediction budget.
def cap (count budget : Nat) : Nat :=
  -- choose the count unless it is larger than the budget
  min count budget

-- The row count prediction reports for one scan.
def rowsScanned (source : Source) (scanRows indexRows budget : Nat) : Nat :=
  -- index scans use the index count; collection scans use the row count
  match source with
  | .scan => cap scanRows budget
  | .index => cap indexRows budget

-- The document-fetch prediction mirrors the reported row count.
def docFetches (source : Source) (scanRows indexRows budget : Nat) : Nat :=
  -- one document fetch is estimated for each row or index entry read
  rowsScanned source scanRows indexRows budget

-- The stored-field fetch prediction is the row estimate times declared fields.
def fieldFetches (source : Source) (scanRows indexRows fields budget : Nat) : Nat :=
  -- every estimated row contributes the same declared stored fields
  rowsScanned source scanRows indexRows budget * fields

-- Promise: a prediction never reports more rows than its probe budget.
theorem rows_bounded (source : Source) (scanRows indexRows budget : Nat) :
    rowsScanned source scanRows indexRows budget <= budget := by
  -- `min` is never greater than its right argument
  cases source <;> simp [rowsScanned, cap] <;> exact Nat.min_le_right _ _

-- Promise: document fetches are exactly the reported row estimate.
theorem doc_fetches_match_rows (source : Source) (scanRows indexRows budget : Nat) :
    docFetches source scanRows indexRows budget =
      rowsScanned source scanRows indexRows budget := by
  -- the two definitions are intentionally the same count
  rfl

-- Promise: with at least one stored field, the field estimate covers every row.
theorem rows_covered_by_field_fetches
    (source : Source) (scanRows indexRows fields budget : Nat) (fieldsPositive : 0 < fields) :
    rowsScanned source scanRows indexRows budget <=
      fieldFetches source scanRows indexRows fields budget := by
  -- multiplying by a positive field count cannot reduce the row count
  simp [fieldFetches]
  exact Nat.le_mul_of_pos_right _ fieldsPositive

-- Promise: a scan source uses only the collection row count.
theorem scan_uses_plan_rows (scanRows indexRows budget : Nat) :
    rowsScanned .scan scanRows indexRows budget = cap scanRows budget := by
  -- the source selected the collection scan branch
  rfl

-- Promise: an index source uses only the index-entry estimate.
theorem index_uses_index_rows (scanRows indexRows budget : Nat) :
    rowsScanned .index scanRows indexRows budget = cap indexRows budget := by
  -- the source selected the index scan branch
  rfl

end ExplainPrediction
