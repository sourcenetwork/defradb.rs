/-!
A reader asks for several subtotals over the same nested group.
Each target must use its own filter at every depth. It must never count hidden rows,
change the group's member list or remove rows needed by a sibling subtotal.

Rust: crates/engine/query/src/planner/builder/groupby.rs
`apply_groupby_ordering_limit`
Rust: crates/engine/query/src/plan/groupby/rendering.rs
`compute_inline_aggregate`
-/
namespace SubgroupTargets -- Model independent reductions over a shared subgroup.

-- Each target reads the original subgroup, not the preceding alias's output.
structure Member where -- A physical scan row may be hidden from all aggregates.
  hidden : Bool -- Visibility is independent of the predicate.
  age : Nat -- The fixture sums ages.

def reduce (p : Member → Bool) : List Member → Nat -- Accumulate one target in scan order.
  | [] => 0 -- No selected samples contribute zero.
  | row :: rows => -- Inspect the next member of this subgroup.
    if !row.hidden && p row then row.age + reduce p rows else reduce p rows -- Never add an unselected value.

-- Reducing the matching visible rows gives exactly the total after both filters.
theorem selected (p : Member → Bool) (rows : List Member) : -- Predicate evaluation sees the entire row before projection.
    reduce p rows = (((rows.filter fun r => !r.hidden).filter p).map Member.age).sum := by -- Compare to two explicit selection passes.
  induction rows with -- Examine every possible member list.
  | nil => rfl -- Both totals start at zero.
  | cons head tail ih => -- Split by visibility and by the current target's decision.
    cases v : head.hidden <;> cases h : p head <;> simp [reduce, v, h, ih] -- Exactly one case contributes this age.

-- Sibling predicates that split visible rows must add up to the unfiltered total.
theorem partition (p : Member → Bool) (rows : List Member) : -- Opposite sibling filters account for every visible row once.
    reduce p rows + reduce (fun r => !(p r)) rows = reduce (fun _ => true) rows := by -- Neither sibling can drain the other.
  induction rows with -- Keep the sibling inputs identical through the fold.
  | nil => rfl -- The empty subgroup has zero total.
  | cons head tail ih => -- Consider the next row on both sides.
    cases v : head.hidden <;> cases h : p head <;> simp [reduce, v, h] <;> omega -- A hidden value enters neither side; a visible value enters exactly one.

end SubgroupTargets -- Finish the model of independent reductions over a shared subgroup.
