-- A row has scores [2, 3] and a marker of 40. The caller asks to see
-- the marker as "scores" and also asks for the total of the real array.
-- Return 40 and 5, even if the marker changes or the array is empty.
-- Rust: crates/engine/query/src/document/mapping.rs render_aggregate_input, aggregate_input
-- Rust: crates/engine/query/src/planner/builder/scan_setup.rs build_scan_setup
-- Rust: crates/engine/query/src/runner/query/nested.rs execute_nested_select_with_planner
-- Rust: crates/engine/query/src/runner/query/relation_aggregate.rs compute_relation_aggregates
namespace InlineAggregateAlias

inductive Slot where -- Physical fields are independent of output names.
  | marker | scores -- A scalar and an array occupy different slots.
  deriving DecidableEq

inductive Key where -- Names used while building one result.
  | scores | tag | privateInput -- The private key cannot be selected by the caller.
  deriving DecidableEq

def output (collision : Bool) : Key := if collision then .scores else .tag -- The marker's public alias.

def binding (collision : Bool) : Key := if collision then .privateInput else .scores -- Use a free name for the array.

def render (collision : Bool) (key : Key) : Slot := -- Resolve the input key to its physical field.
  if key = output collision then .marker else .scores -- The public alias always denotes the marker.

def total (collision : Bool) (marker : Int) (items : List Int) : Int := -- Compute the requested sum.
  match render collision (binding collision) with -- Follow the planner's binding.
  | .marker => marker -- Reading the alias by mistake would give the scalar.
  | .scores => items.sum -- Read the actual array, including the empty case.

theorem independent (collision : Bool) (marker : Int) (items : List Int) : -- Any marker or array.
    total collision marker items = items.sum := by -- The scalar cannot affect the sum.
  cases collision <;> rfl -- Both choices reach the array slot.

theorem keep_public (collision : Bool) : -- It must be safe to remove the temporary input.
    output collision ≠ binding collision := by -- Cleanup cannot remove the public marker.
  cases collision <;> decide -- Compare the two keys in each case.

end InlineAggregateAlias
