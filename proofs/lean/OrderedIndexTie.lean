/-!
Two indexes can visit the same group of rows but list it in different orders.
When the filter cannot tell them apart, pick the one that already lists the
requested page in order. A cheaper scan must not lose just for being unordered.
Rust: crates/engine/query/src/planner/index_selection/conditions.rs
`prefer_ordered_sibling`, after the normal filter winner has been chosen.
-/
namespace OrderedIndexTie

-- The filter winner and a proposed replacement share a prefix only if the
-- scan visits the same equality keys. Scores and available estimates must tie.
structure Scan where
  -- The leading field names and their directions, fixed by equality.
  scope : List (String × Bool)
  -- The filter's score, including any bonus for uniqueness.
  score : Nat
  -- A capped count, or none when no estimate was available.
  count : Option Nat
  -- Can this scan deliver the complete requested order?
  ordered : Bool

-- Keep the ordinary choice unless a tied sibling supplies a missing order.
def prefer (a b : Scan) : Scan :=
  if a.scope ≠ [] ∧ a.scope = b.scope ∧ a.score = b.score ∧ a.count = b.count ∧
      a.ordered = false ∧ b.ordered = true then b else a

-- In either case the new choice keeps the original scan's scope and rank.
theorem keeps_filter (a b : Scan) :
    (prefer a b).scope = a.scope ∧ (prefer a b).score = a.score ∧
    (prefer a b).count = a.count := by
  -- The replacement has all three by the guard. Keeping the winner is trivial.
  unfold prefer
  split <;> simp_all

-- A uniquely matching order wins in either catalog order.
theorem independent_of_install_order (a b : Scan)
    (fixed : b.scope ≠ []) (scope : a.scope = b.scope) (score : a.score = b.score)
    (count : a.count = b.count) (unsorted : a.ordered = false)
    (sorted : b.ordered = true) : prefer a b = b ∧ prefer b a = b := by
  -- We either choose the matching sibling or already have it.
  simp [prefer, fixed, scope, score, count, unsorted, sorted]

end OrderedIndexTie
