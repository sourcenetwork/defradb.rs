-- A merge plan is applied only on the epoch it was read from, and cleanup of
-- retired and live builds shares one page budget.
-- Rust: crates/database/db/src/index/vector/engine/diskann/merge.rs merge and
-- crates/database/db/src/index/vector/epoch_cleanup.rs clear_page. Which
-- cached codes a reader may use is DiskAnnClusterKeys.lean's `covers`.
import Lean.Elab.Tactic.Omega -- Arithmetic closes the page budget without assumptions.
namespace VectorEpochIdentity -- Keep these identity laws together.
-- A stale plan leaves the live log exactly as it was.
def applyPlan (planned live log : Nat) : Nat :=
  if planned = live then 0 else log -- Only the plan's own epoch can be consumed.
-- Different epochs cannot consume one another's pending log.
theorem stale_plan (planned live log : Nat) (different : planned ≠ live) :
    applyPlan planned live log = log := by -- Use the epoch identity, not training state.
  simp [applyPlan, different] -- The unmatched branch returns the unchanged log.
-- Retired and live entries share one page budget, not one budget each.
theorem page_budget (retired live limit : Nat) (oldFits : retired ≤ limit)
    (newFits : live ≤ limit - retired) : retired + live ≤ limit := by
  omega -- The remaining budget bounds the second phase after the first.
end VectorEpochIdentity -- Finish the identity contract.
