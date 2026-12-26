-- A cache version keeps the epoch above the generation's 64 bits.
-- Rust: crates/database/db/src/index/vector/engine/diskann/cache.rs version.
import Lean.Elab.Tactic.Omega -- Arithmetic checks the disjoint bit ranges without assumptions.
namespace VectorEpochIdentity -- Keep these identity laws together.
-- Each generation occupies exactly the low 64 bits.
def width : Nat := 18446744073709551616 -- Two to the power 64.
-- The epoch occupies the higher bits; the generation occupies the lower bits.
def pack (epoch generation : Nat) : Nat := epoch * width + generation
-- Equal packed identities mean both epochs and generations agree.
theorem injective (a b x y : Nat) (hx : x < width) (hy : y < width)
    (same : pack a x = pack b y) : a = b ∧ x = y := by -- Bound the low bits.
  unfold pack width at * -- Expose the exact arithmetic of the Rust shifts.
  omega -- Distinct high words cannot be cancelled by bounded low words.
-- A 32-bit epoch and 64-bit generation fit safely inside a u128.
theorem fits (epoch generation : Nat) (he : epoch < 4294967296)
    (hg : generation < width) :
    pack epoch generation < 340282366920938463463374607431768211456 := by
  unfold pack width at * -- Expand the fixed limits of each component.
  omega -- Their sum occupies fewer than 128 bits.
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
