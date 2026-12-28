/-!
Grouped SUM rendering starts after accumulation. The modeled Float totals are
finite binary64 whole values; zero means +0.0. It does not cover fractional or
negative zero totals, exact integer sums, or projections.
The declaredFloat and roundedIntMax cases also describe Sagax top-level SUM:
`crates/engine/query/src/sagax_bridge/exec.rs` (`format_top_level_aggregate`)
uses the same half-open narrowing rule. Its empty result is signed zero.
Volcano carries the field kind from `crates/engine/query/src/planner/aggregates.rs`
(`Planner::add_aggregate_nodes`) through `crates/engine/query/src/plan/aggregate/node.rs`
(`AggregateOp::init_accumulator_as`). In `crates/engine/query/src/plan/aggregate/sum.rs`,
`SumOp::accumulate` records observed float inputs and `SumOp::finalize` passes that
flag to `SumOp::sum_to_json`. Sagax grouped output from
`crates/engine/query/src/sagax_bridge/lower.rs` (`lower_group_by`) uses
`crates/engine/query/src/sagax_bridge/exec.rs` (`f64_to_defradb_json`), whose float
flag tests the total's fraction or negative zero, not the inputs.
A true Float at 2^63 remains a float. A lone physical Int64 MAX still renders
signed: Volcano bypasses the Float guard, and Sagax emits its Int64 result directly
(`crates/engine/query/src/sagax_bridge/exec.rs`, `render_chunk_cell`).
`crates/database/db/tests/sagax_parity.rs` (`sagax_grouped_sum_at_signed_boundary_matches_volcano`)
checks the floating interval and exact Int64 MAX, including nested groups,
and verifies that Sagax answers the compiled grouped query. The native cases in
`tools/integration-test/tests/testo/query/float_json_boundary.rs` exercise both
settings: a boundary input may cancel back inside the range, and a fractional
total must stay fractional regardless of the setting.
-/

namespace GroupedSumJsonBoundary

-- The first whole Float above signed 64-bit range.
def edge : Int := 2 ^ 63

-- A result tracks its JSON number spelling as well as its exact modeled value.
inductive Token where
  | signed (value : Int)
  | float (value : Int)
  deriving DecidableEq

-- One computed total, with what the executor knows about its inputs.
inductive Group where
  | declaredFloat (total : Int) -- No observed input already forces float output.
  | observedFloat (total : Int) -- Volcano recorded an input that forces float output.
  | roundedIntMax               -- A lone physical Int64 MAX rounds to `edge` on Volcano.

-- Only Volcano records the spelling of each input in its grouped accumulator.
inductive Executor where
  | volcano
  | sagax

-- Turn off one check at a time to show what it protects.
structure Guards where
  strictUpperBound : Bool := true   -- Reject the first value past signed MAX.
  respectLowerBound : Bool := true  -- Reject values below signed MIN.
  respectSourceKind : Bool := true  -- Do not mistake a physical Int for a Float.
  respectObservedFloat : Bool := true -- Keep Volcano's preexisting Float spelling.

-- Narrowing outside the half-open interval saturates at the corresponding bound.
def renderNarrowableFloat (guards : Guards) (n : Int) : Token :=
  -- Only whole values between the two bounds can take the signed path.
  if (guards.respectLowerBound = true → -edge ≤ n) ∧
      (n < edge ∨ (guards.strictUpperBound = false ∧ n = edge)) then
    -- If a broken switch admits an out-of-range value, show the cast saturating.
    .signed (if n < -edge then -edge else if n = edge then edge - 1 else n)
  else
    -- The Float path retains the original magnitude.
    .float n

-- Render the same computed total according to what the executor knows.
def render (executor : Executor) (guards : Guards) : Group → Token
  -- When no input forces a Float spelling, both executors can narrow.
  | .declaredFloat n => renderNarrowableFloat guards n
  | .observedFloat n =>
    -- Volcano knows about input spellings; Sagax only knows its computed total here.
    match executor with
    | .volcano => if guards.respectObservedFloat then .float n else renderNarrowableFloat guards n
    | .sagax => renderNarrowableFloat guards n
  | .roundedIntMax =>
    -- This rounded value started as a physical Int, so keep the signed maximum.
    if guards.respectSourceKind then .signed (edge - 1) else renderNarrowableFloat guards edge

-- Whole, narrowable Float totals keep the signed spelling inside the interval.
theorem signed_range (executor : Executor) (n : Int) (lo : -edge ≤ n) (hi : n < edge) :
    render executor {} (.declaredFloat n) = .signed n := by
  -- An in-range value is neither boundary that could saturate.
  have notEdge : n ≠ edge := by omega
  have notBelow : ¬ n < -edge := by omega
  -- Simplifying the guards leaves the input unchanged in a signed token.
  simp [render, renderNarrowableFloat, lo, hi, notEdge, notBelow]

-- Both sides of the half-open interval keep the computed Float value.
theorem outside_range (executor : Executor) (n : Int) (outside : n < -edge ∨ edge ≤ n) :
    render executor {} (.declaredFloat n) = .float n := by
  -- Either side outside the interval fails the corresponding check.
  rcases outside with below | above
  · have notLo : ¬ -edge ≤ n := by omega
    -- Below the lower bound, there can be no signed result.
    simp [render, renderNarrowableFloat, notLo]
  · have notHi : ¬ n < edge := by omega
    -- At or above the upper bound, there can be no signed result.
    simp [render, renderNarrowableFloat, notHi]

-- In particular, the first unsigned value cannot take the signed path.
theorem upper_boundary (executor : Executor) :
    render executor {} (.declaredFloat edge) = .float edge :=
  outside_range executor edge (Or.inr (Int.le_refl edge))

-- Volcano preserves the spelling of the preexisting observed-Float path.
theorem observed_float_stays_float (n : Int) :
    render .volcano {} (.observedFloat n) = .float n := rfl

-- For a whole total, Sagax does not need to know the input spellings.
theorem sagax_whole_ignores_observed_float (n : Int) :
    render .sagax {} (.observedFloat n) = render .sagax {} (.declaredFloat n) := rfl

-- For example, 0.5 + (-0.5) gives the same whole +0.0 total but distinct JSON tokens.
theorem observed_positive_zero_tokens :
    render .volcano {} (.observedFloat 0) = .float 0 ∧
    render .sagax {} (.observedFloat 0) = .signed 0 :=
  ⟨rfl, rfl⟩

-- A lone physical Int64 MAX still renders as signed MAX in both executors.
theorem rounded_int_max_stays_signed (executor : Executor) :
    render executor {} .roundedIntMax = .signed (edge - 1) := rfl

-- An inclusive upper bound saturates the input instead of preserving its value.
theorem inclusive_upper_bound_loses_value (executor : Executor) :
    render executor { strictUpperBound := false } (.declaredFloat edge) = .signed (edge - 1) := rfl

-- The binary64 value immediately below -2^63 must not saturate to i64::MIN.
theorem omitting_lower_bound_loses_value (executor : Executor) :
    render executor { respectLowerBound := false } (.declaredFloat (-edge - 2048)) =
      .signed (-edge) := rfl

-- Ignoring the input flag changes Volcano's established zero spelling.
theorem ignoring_observed_float_loses_volcano_spelling :
    render .volcano { respectObservedFloat := false } (.observedFloat 0) = .signed 0 := rfl

-- Ignoring the physical Int kind makes the rounded maximum appear to be a Float.
theorem ignoring_source_kind_loses_signed_max (executor : Executor) :
    render executor { respectSourceKind := false } .roundedIntMax = .float edge := rfl

end GroupedSumJsonBoundary

#print axioms GroupedSumJsonBoundary.signed_range
#print axioms GroupedSumJsonBoundary.outside_range
#print axioms GroupedSumJsonBoundary.upper_boundary
#print axioms GroupedSumJsonBoundary.observed_float_stays_float
#print axioms GroupedSumJsonBoundary.sagax_whole_ignores_observed_float
#print axioms GroupedSumJsonBoundary.observed_positive_zero_tokens
#print axioms GroupedSumJsonBoundary.rounded_int_max_stays_signed
#print axioms GroupedSumJsonBoundary.inclusive_upper_bound_loses_value
#print axioms GroupedSumJsonBoundary.omitting_lower_bound_loses_value
#print axioms GroupedSumJsonBoundary.ignoring_observed_float_loses_volcano_spelling
#print axioms GroupedSumJsonBoundary.ignoring_source_kind_loses_signed_max
