/-
Each SQL comparison starts as a leaf. Joining two branches adds one step
above the deeper one. Before building the tree we can keep just these
heights, even when a whole chain has no parentheses. A clause must never
pass the height check with an overlong path.
Rust: crates/database/pg-compat/src/bridge/parser.rs, Depth::join and
check_depth. The tokenizer and SQL grammar are outside this arithmetic.
-/
import Std

namespace PgPredicateDepth

-- An absent left branch means there is no pending operator at this precedence.
def join (left : Option Nat) (right : Nat) : Nat :=
  match left with
  -- With only one operand, there is nothing to join.
  | none => right
  -- Otherwise both branches acquire one more parent.
  | some height => max height right + 1

-- A single comparison needs no Boolean step.
def chain : Nat → Nat
  | 0 => 0
  -- Each further AND (or each further OR) takes the previous result on its left.
  | n + 1 => join (some (chain n)) 0

-- A flat chain consumes exactly one level per connector, for any length.
theorem chain_depth (n : Nat) : chain n = n := by
  -- Start from the first comparison and add one comparison at a time.
  induction n with
  | zero => rfl
  -- The new leaf has height zero and cannot exceed the earlier result.
  | succ n ih => simp [chain, join, ih]

-- Both branches of any admitted join fit below its root, including grouped branches.
theorem branches_fit (left right limit : Nat)
    (fits : join (some left) right ≤ limit) :
    left + 1 ≤ limit ∧ right + 1 ≤ limit := by
  -- The larger branch, plus the step for this operator, already fits.
  change max left right + 1 ≤ limit at fits
  -- Each individual branch is no larger than the maximum.
  exact ⟨Nat.le_trans (Nat.succ_le_succ (Nat.le_max_left _ _)) fits,
         Nat.le_trans (Nat.succ_le_succ (Nat.le_max_right _ _)) fits⟩

-- The last allowed chain fits, but adding just one connector no longer does.
theorem boundary (limit : Nat) : chain limit ≤ limit ∧ ¬ chain (limit + 1) ≤ limit := by
  -- Replace both heights with their connector counts.
  simp [chain_depth]

end PgPredicateDepth

#print axioms PgPredicateDepth.chain_depth
#print axioms PgPredicateDepth.branches_fit
#print axioms PgPredicateDepth.boundary
