/-!
A client submits a long SQL filter that fits the statement nesting limit.
Writing one nested group per comparison can overwhelm the document parser.
Flattening a chain must not lose a term or mix a neighboring AND with an OR.

Rust: crates/database/pg-compat/src/bridge/expr.rs
`translate_binary_op`, `collect_terms`
-/
namespace PgFilterChain -- A client submits a long SQL filter that fits the statement nesting limit.

def join (all a b : Bool) : Bool := if all then a && b else a || b -- Combine two predicates with the caller's operator.

def evaluate (all : Bool) : List Bool → Bool -- Fold one group without changing the order of its conditions.
  | [] => all -- The identity is true for AND and false for OR.
  | p :: ps => join all p (evaluate all ps) -- Only neighboring conditions of this group are combined.

-- Either operator can regroup three conditions without changing which rows pass.
theorem associative (all a b c : Bool) : -- Choose arbitrary truth values for the operands.
    join all (join all a b) c = join all a (join all b c) := by -- The operator is fixed across both joins.
  cases all <;> cases a <;> cases b <;> cases c <;> rfl -- The truth tables agree in every case.

-- Joining two same-operator groups has the same result as splicing their ordered terms.
theorem splice (all : Bool) (left right : List Bool) : -- Each term may itself stand for a mixed subgroup.
    evaluate all (left ++ right) = join all (evaluate all left) (evaluate all right) := by -- Compare a single list with two branches.
  induction left with -- Grow the first group one condition at a time.
  | nil => cases all <;> simp [evaluate, join] -- An empty first list adds no restrictions.
  | cons p ps ih => -- Keep the front predicate and flatten the rest.
    change join all p (evaluate all (ps ++ right)) = join all (join all p (evaluate all ps)) (evaluate all right) -- Expose the first join.
    rw [ih, associative] -- Splice the tail and use the same operator on both sides.

end PgFilterChain -- Splice equal operators only, preserving nesting boundaries and row matches.
