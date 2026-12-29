-- A filter asks for a number between two stored numbers. The nearest stored
-- number can sit on either side. Check it against the real filter, not itself.
-- Rust: crates/engine/query/src/planner/index_selection/values.rs range_bound
namespace Float32Range

-- A query can ask for a strict or a closed comparison on either side.
def accepts (lower closed : Bool) (row cut : Int) : Prop :=
  -- A lower bound keeps larger rows. An upper bound keeps smaller ones.
  (if lower then cut < row else row < cut) ∨ (closed = true ∧ row = cut)

-- Key and value ranks stand for their order, not machine representations.
-- Off the rounded key, the row is on the same side of the original threshold.
-- This is the nearest-key assumption; it is not an IEEE conversion proof.
theorem same_rows (lower closed : Bool) (row cut rounded : Int)
    -- A smaller stored value must already lie below the requested cut.
    (below : row < rounded → row < cut)
    -- The same guarantee holds on the larger side.
    (above : rounded < row → cut < row) :
    -- Keep the ordinary side of the range, plus a passing endpoint.
    ((if lower then rounded < row else row < rounded) ∨
      -- Only the single rounded key needs the original comparison.
      (row = rounded ∧ accepts lower closed rounded cut)) ↔
      -- The result must be exactly the set the filter would keep.
      accepts lower closed row cut := by
  -- Consider both directions and both kinds of comparison.
  cases lower <;> cases closed <;> simp [accepts] <;> omega

-- A strict lower bound rounded up would discard the key if left strict.
theorem strict_loses : accepts true false 100 99 ∧ ¬ accepts true false 100 100 := by
  -- One hundred exceeds ninety-nine but not itself.
  simp [accepts]

-- This completes the endpoint rule.
end Float32Range
