/-
A SQL join starts with primary rows in fetch order. At each clause it tries
matching rows in fetch order, or just one null choice for an unmatched LEFT
clause. It keeps a frame for each open level, not a list of complete paths.

Rust: `crates/database/pg-compat/src/handler/query_join.rs`, `JoinWalker::descend`,
`backtrack`, `advance` and `window`. We take the matches for a given prefix as
given: the model does not claim to verify SQL translation, key lookup, grouping
or sorting. Each sibling forest represents the untried choices in one frame.
The TLA+ model separately checks the raw cursors that represent these suffixes.
-/
import Std

namespace SqlJoinWalk

-- One ordered set of choices: no choice, a complete path, or an open clause.
inductive Forest (α : Type) where
  | stop
  | row (path : α) (siblings : Forest α)
  | descend (children siblings : Forest α)

-- The old eager product concatenates all child paths before the next sibling.
def Forest.product : Forest α → List α
  | .stop => []
  | .row path siblings => path :: siblings.product
  | .descend children siblings => children.product ++ siblings.product

-- Give a clause two units: entering it creates another frame to pop later.
def Forest.cost : Forest α → Nat
  | .stop => 0
  | .row _ siblings => siblings.cost + 1
  | .descend children siblings => children.cost + siblings.cost + 2

-- The first frame is the deepest; later frames remember its outer siblings.
abbrev Stack (α : Type) := List (Forest α)

-- Finish the current level before resuming any outer level.
def pending : Stack α → List α
  | [] => []
  | frame :: outer => frame.product ++ pending outer

-- Count pending work plus one unit to remove each frame when exhausted.
def cost : Stack α → Nat
  | [] => 0
  | frame :: outer => frame.cost + cost outer + 1

-- Pop exhausted frames, visit a leaf, or descend with the siblings saved.
def step : Stack α → Option (Option α × Stack α)
  | [] => none
  | .stop :: outer => some (none, outer)
  | .row path siblings :: outer => some (some path, siblings :: outer)
  | .descend children siblings :: outer => some (none, children :: siblings :: outer)

-- Every real move uses up work, including a pop or a descent with no result.
theorem step_lowers_cost (h : step frames = some (visit, next)) : cost next < cost frames := by
  cases frames with
  | nil => simp [step] at h
  | cons frame outer =>
    cases frame <;> simp [step] at h <;> rcases h with ⟨rfl, rfl⟩ <;>
      simp [cost, Forest.cost] <;> omega

-- A step accounts for exactly its own visit and leaves the remaining order intact.
theorem step_preserves_order (h : step frames = some (visit, next)) :
    pending frames = visit.toList ++ pending next := by
  cases frames with
  | nil => simp [step] at h
  | cons frame outer =>
    cases frame <;> simp [step] at h <;> rcases h with ⟨rfl, rfl⟩ <;>
      simp [pending, Forest.product, List.append_assoc]

-- If there is no move, there are no remaining paths to visit.
theorem no_step_no_paths (h : step frames = none) : pending frames = [] := by
  cases frames with
  | nil => rfl
  | cons frame outer => cases frame <;> simp [step] at h

-- While the budget is positive, count visits (not projections); internal moves
-- use only fuel. No step runs after the last budgeted visit.
def visits : Nat → Nat → Stack α → List α
  | 0, _, _ => []
  | _ + 1, 0, _ => []
  | fuel + 1, budget + 1, frames =>
    match step frames with
    | none => []
    | some (none, next) => visits fuel (budget + 1) next
    | some (some path, next) => path :: visits fuel budget next

-- With enough fuel, walking visits exactly the requested prefix of the eager
-- product: it neither replays a complete path nor visits past the budget.
theorem visits_prefix (fuel budget : Nat) (frames : Stack α) (enough : cost frames ≤ fuel) :
    visits fuel budget frames = (pending frames).take budget := by
  induction fuel generalizing budget frames with
  | zero =>
    cases frames with
    | nil => simp [visits, pending]
    | cons frame outer => simp [cost] at enough
  | succ fuel ih =>
    cases budget with
    | zero => simp [visits]
    | succ budget =>
      cases h : step frames with
      | none => simp [visits, h, no_step_no_paths h]
      | some move =>
        obtain ⟨visit, next⟩ := move
        have smaller : cost next < cost frames := step_lowers_cost h
        have fits : cost next ≤ fuel := by omega
        have order := step_preserves_order h
        cases visit <;> simp [visits, h, order, ih _ next fits]

-- OFFSET counts whole visited paths; LIMIT zero stops even before OFFSET.
def windowVisits (skip take : Nat) (forest : Forest α) : List α :=
  if take = 0 then [] else visits (cost [forest]) (skip + take) [forest]

-- Early stop keeps the old product order and consumes no unneeded leaf visits.
theorem window_visits_prefix (skip take : Nat) (forest : Forest α) :
    windowVisits skip take forest =
      if take = 0 then [] else forest.product.take (skip + take) := by
  simp [windowVisits, visits_prefix, pending]

-- Even an OFFSET that exceeds the input consumes nothing at LIMIT zero.
theorem window_zero_no_visits (skip : Nat) (forest : Forest α) :
    windowVisits skip 0 forest = [] := by
  simp [windowVisits]

-- Projecting after skipping yields the legacy eager-product window.
theorem window_rows (skip take : Nat) (forest : Forest α) :
    (windowVisits skip take forest).drop skip = (forest.product.drop skip).take take := by
  rw [window_visits_prefix]
  by_cases zero : take = 0
  · simp [zero]
  · rw [if_neg zero]
    exact (List.take_drop take skip forest.product).symm

end SqlJoinWalk
