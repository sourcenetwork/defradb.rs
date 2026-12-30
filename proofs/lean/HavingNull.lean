/-!
A SQL reader filters groups with numeric HAVING comparisons, AND and OR.
A null result is unknown, not zero. Only true predicates keep the group.
A missing or malformed aggregate result must fail the query, not turn into a number.

Rust: crates/database/pg-compat/src/handler/query_aggregate.rs
`encode_grouped_response`, `evaluate_having`, `evaluate_single_having`
-/
namespace HavingNull -- A SQL reader filters groups with numeric HAVING comparisons, AND and OR.

inductive Truth where -- SQL distinguishes false from an unknown comparison.
  | yes | no | unknown -- A null numeric operand gives the third result.
  deriving DecidableEq -- Compare truth values when combining predicates.

def keep : Truth → Bool -- HAVING returns a group only when its predicate is true.
  | .yes => true -- A true comparison lets the group through.
  | _ => false -- False and unknown both discard it.

def both : Truth → Truth → Truth -- SQL conjunction is false if either operand is false.
  | .no, _ | _, .no => .no -- False dominates a missing value.
  | .yes, .yes => .yes -- Both operands have to be true.
  | _, _ => .unknown -- Any remaining pair includes an unknown.

def either : Truth → Truth → Truth -- SQL disjunction is true if either operand is true.
  | .yes, _ | _, .yes => .yes -- True dominates a missing value.
  | .no, .no => .no -- Both comparisons failed.
  | _, _ => .unknown -- No true result could settle this missing comparison.

-- The filter may track just the true cases for each supported conjunction.
theorem conjunction (a b : Truth) : keep (both a b) = (keep a && keep b) := by -- Compare the filter to SQL before projecting the result.
  cases a <;> cases b <;> rfl -- Cover every truth pair including two nulls.

-- The same projection preserves disjunction, even for unknown OR true.
theorem disjunction (a b : Truth) : keep (either a b) = (keep a || keep b) := by -- Compare every way the group could qualify.
  cases a <;> cases b <;> rfl -- No other operator is needed in the supported predicate grammar.

-- A null operand by itself never selects the group.
theorem dropped : keep .unknown = false := rfl -- Unknown is not a numeric comparison with zero.

end HavingNull -- Keep a group exactly when its predicate is true and preserve any null in its output.
