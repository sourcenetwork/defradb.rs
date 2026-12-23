/-
A SQL join starts with primary rows in fetch order. At each clause it tries
matching rows in fetch order, or just one null choice for an unmatched LEFT
clause. It keeps a frame for each open level, not a list of complete paths.

Rust: `crates/database/pg-compat/src/handler/query_join.rs`, `JoinWalker::descend`,
`backtrack`, `advance` and `window`. `WalkOn::build` reads right rows backwards
and prepends each row to its typed key's chain. We show this gives the same
siblings as a forward scan. We assume ordinary map lookup and equality on
already normalized, non-null keys. TLA+ checks the cursors between siblings.
-/
import Std -- Use Lean's standard lists and arithmetic.

namespace SqlJoinWalk -- Keep the join walker's names together.

-- A bucket contains the positions of rows for one key, newest insertion first.
def indexRows : List (Option Nat × Nat) → Nat → List Nat
  | [], _ => [] -- An empty table has no matches.
  | (none, _) :: rows, key => indexRows rows key -- Never link a null key.
  | (some k, pos) :: rows, key => -- Index the later rows first, then update this bucket.
    let later := indexRows rows key -- This was the old chain head and its successors.
    if k = key then pos :: later else later -- Only the matching bucket changes.

-- Each chain lists all matching right rows in fetch order, including duplicates.
theorem index_order (rows : List (Option Nat × Nat)) (key : Nat) :
    indexRows rows key = rows.filterMap (fun row => -- Compare with scanning from the front.
      if row.1 = some key then some row.2 else none) := by -- Keep just matching positions.
  induction rows with -- Start at the end of the input.
  | nil => rfl -- Both choices produce no positions.
  | cons row rows ih => -- Add one earlier row.
    rcases row with ⟨k, pos⟩ -- Read its nullable key and position.
    cases k with -- Decide whether this row can match.
    | none => simp [indexRows, ih] -- Both paths skip a null.
    | some k => by_cases same : k = key <;> simp [indexRows, same, ih] -- Both prepend exactly on equality.

-- One ordered set of choices: no choice, a complete path, or an open clause.
inductive Forest (α : Type) where
  | stop -- No choices remain here.
  | row (path : α) (siblings : Forest α) -- A complete path comes before its remaining peers.
  | descend (children siblings : Forest α) -- Try this choice's children before its peers.

-- The old eager product concatenates all child paths before the next sibling.
def Forest.product : Forest α → List α
  | .stop => [] -- An exhausted clause contributes nothing.
  | .row path siblings => path :: siblings.product -- Put this path first.
  | .descend children siblings => children.product ++ siblings.product -- Finish this branch first.

-- Give a clause two units: entering it creates another frame to pop later.
def Forest.cost : Forest α → Nat
  | .stop => 0 -- There is no work inside an empty forest.
  | .row _ siblings => siblings.cost + 1 -- Charge one move to visit this path.
  | .descend children siblings => children.cost + siblings.cost + 2 -- Pay for both groups and entry and exit.

-- The first frame is the deepest; later frames remember its outer siblings.
abbrev Stack (α : Type) := List (Forest α)

-- Finish the current level before resuming any outer level.
def pending : Stack α → List α
  | [] => [] -- No frames means no paths left.
  | frame :: outer => frame.product ++ pending outer -- List the deepest frame's paths first.

-- Count pending work plus one unit to remove each frame when exhausted.
def cost : Stack α → Nat
  | [] => 0 -- An empty stack needs no moves.
  | frame :: outer => frame.cost + cost outer + 1 -- Add this frame's work and its final pop.

-- Pop exhausted frames, visit a leaf, or descend with the siblings saved.
def step : Stack α → Option (Option α × Stack α)
  | [] => none -- No frame means no move at all.
  | .stop :: outer => some (none, outer) -- Drop the empty frame without visiting a path.
  | .row path siblings :: outer => some (some path, siblings :: outer) -- Visit once and save the rest.
  -- Push the children ahead of the saved siblings without reporting a visit.
  | .descend children siblings :: outer => some (none, children :: siblings :: outer)

-- Every real move uses up work, including a pop or a descent with no result.
theorem step_lowers_cost (h : step frames = some (visit, next)) : cost next < cost frames := by
  cases frames with -- Is there a frame to move from?
  | nil => simp [step] at h -- An empty stack contradicts the assumed move.
  | cons frame outer => -- Examine the deepest frame.
    cases frame <;> simp [step] at h <;> rcases h with ⟨rfl, rfl⟩ <;> -- Substitute each move's result.
      simp [cost, Forest.cost] <;> omega -- Compare the work before and after each move.

-- A step accounts for exactly its own visit and leaves the remaining order intact.
theorem step_preserves_order (h : step frames = some (visit, next)) :
    pending frames = visit.toList ++ pending next := by -- Put any visit before the remaining paths.
  cases frames with -- Does the walker have a frame?
  | nil => simp [step] at h -- No move could have happened here.
  | cons frame outer => -- Check the first frame's effect on order.
    cases frame <;> simp [step] at h <;> rcases h with ⟨rfl, rfl⟩ <;> -- Use the actual visit and stack.
      simp [pending, Forest.product, List.append_assoc] -- Regroup the lists without reordering paths.

-- If there is no move, there are no remaining paths to visit.
theorem no_step_no_paths (h : step frames = none) : pending frames = [] := by
  cases frames with -- Check both possible stack shapes.
  | nil => rfl -- An empty stack already lists no paths.
  | cons frame outer => cases frame <;> simp [step] at h -- Every kind of frame permits a move.

-- While the budget is positive, count visits (not projections); internal moves
-- use only fuel. No step runs after the last budgeted visit.
def visits : Nat → Nat → Stack α → List α
  | 0, _, _ => [] -- No fuel means no more moves.
  | _ + 1, 0, _ => [] -- A full window stops even a walker with fuel left.
  | fuel + 1, budget + 1, frames => -- Both a move and a visit are affordable.
    match step frames with -- See what one move produces.
    | none => [] -- The stack ran out first.
    | some (none, next) => visits fuel (budget + 1) next -- Spend fuel but keep the visit allowance.
    | some (some path, next) => path :: visits fuel budget next -- Record this path and spend one visit.

-- With enough fuel, walking visits exactly the requested prefix of the eager
-- product: it neither replays a complete path nor visits past the budget.
theorem visits_prefix (fuel budget : Nat) (frames : Stack α) (enough : cost frames ≤ fuel) :
    visits fuel budget frames = (pending frames).take budget := by -- Compare visits with the first paths.
  induction fuel generalizing budget frames with -- Prove this for any stack and budget as fuel grows.
  | zero => -- With no fuel, enough fuel can only mean no work.
    cases frames with -- Check whether a frame remains.
    | nil => simp [visits, pending] -- Both lists are empty.
    | cons frame outer => simp [cost] at enough -- Even popping one frame needs fuel.
  | succ fuel ih => -- We can use the result for one less unit of fuel.
    cases budget with -- Are any visits still allowed?
    | zero => simp [visits] -- Both sides stop immediately.
    | succ budget => -- At least one more visit is allowed.
      cases h : step frames with -- Remember how the next move turned out.
      | none => simp [visits, h, no_step_no_paths h] -- No move means no paths on either side.
      | some move => -- One unit of fuel was spent.
        obtain ⟨visit, next⟩ := move -- Separate the optional path from the new stack.
        have smaller : cost next < cost frames := step_lowers_cost h -- Less work remains.
        have fits : cost next ≤ fuel := by omega -- The remaining fuel still covers it.
        have order := step_preserves_order h -- Any visit comes first in the old list.
        -- Apply the shorter walk's result with one fewer visit allowed only if we saw a path.
        cases visit <;> simp [visits, h, order, ih _ next fits]

-- OFFSET counts whole visited paths; LIMIT zero stops even before OFFSET.
def windowVisits (skip take : Nat) (forest : Forest α) : List α :=
  if take = 0 then [] else visits (cost [forest]) (skip + take) [forest] -- Otherwise count skips and results.

-- Early stop keeps the old product order and consumes no unneeded leaf visits.
theorem window_visits_prefix (skip take : Nat) (forest : Forest α) :
    windowVisits skip take forest = -- Compare the walk with the eager list.
      if take = 0 then [] else forest.product.take (skip + take) := by -- Include skipped paths only if needed.
  simp [windowVisits, visits_prefix, pending] -- Apply the prefix result to the single starting frame.

-- Even an OFFSET that exceeds the input consumes nothing at LIMIT zero.
theorem window_zero_no_visits (skip : Nat) (forest : Forest α) :
    windowVisits skip 0 forest = [] := by -- Expect an empty visit list for any skip count.
  simp [windowVisits] -- The zero-limit branch returns before the walk starts.

-- Projecting after skipping yields the legacy eager-product window.
theorem window_rows (skip take : Nat) (forest : Forest α) :
    -- Drop the skipped visits and compare with skipping first on the full product.
    (windowVisits skip take forest).drop skip = (forest.product.drop skip).take take := by
  rw [window_visits_prefix] -- Replace the walk with the prefix it visits.
  by_cases zero : take = 0 -- Does LIMIT forbid all results?
  · simp [zero] -- Both windows are empty.
  · rw [if_neg zero] -- A positive limit includes the skipped paths in the prefix.
    exact (List.take_drop take skip forest.product).symm -- Dropping them leaves exactly the requested slice.

end SqlJoinWalk -- Close the join walker's namespace.
