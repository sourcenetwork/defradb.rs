/-!
A sender reloads a peer deadline. Its longest configured wait may not be last.
The sender must never discard an earlier rung merely because the final one is
shorter, or let a stale deadline override the receiver’s waiting time.

Rust: crates/engine/storage/src/stores/retry_info.rs
`RetrySchedule::new`, `RetryInfo::bounded_by`, `RetryInfo::bounded_at`
-/
namespace RetryHorizon -- A sender reloads a peer deadline. Its longest configured wait may not be last.

def horizon (rungs : List Nat) : Nat := rungs.foldr max 0 -- Look at every accepted interval, not just the last.

-- Every rung can generate a delay that fits inside the cached horizon.
theorem covers (rungs : List Nat) (r : Nat) (member : r ∈ rungs) : r ≤ horizon rungs := by -- Rung order does not matter.
  induction rungs with -- Examine the first interval, then all the rest.
  | nil => cases member -- An empty schedule has no members.
  | cons head tail ih => -- The maximum covers either possible origin of the delay.
    cases member with -- Distinguish the first rung from a later one.
    | head => exact Nat.le_max_left _ _ -- The first rung cannot exceed the maximum.
    | tail _ rest => exact Nat.le_trans (ih rest) (Nat.le_max_right _ _) -- Later rungs fit by induction.

def load (bound now hint deadline : Nat) : Nat := -- The bound is the saturated wall-clock horizon.
  if deadline > max bound hint then max now hint else deadline -- Bring only a stale schedule forward.

-- A deadline inside the horizon is preserved even with a short repeating rung.
theorem retained (bound now hint deadline : Nat) (valid : deadline ≤ bound) : -- Include the exact upper endpoint.
    load bound now hint deadline = deadline := by -- The receiver can only increase the bound.
  exact if_neg (Nat.not_lt.mpr (Nat.le_trans valid (Nat.le_max_left _ _))) -- A legal deadline cannot trigger the stale guard.

-- When the clock moved too far, the receiver still sets a minimum wait.
theorem stale (bound now hint deadline : Nat) (old : deadline > max bound hint) : -- Neither constraint explains this deadline.
    load bound now hint deadline = max now hint := by -- Drop the stale clock but not receiver backpressure.
  exact if_pos old -- The guard selects the later of now and the hint.

end RetryHorizon -- The full ladder determines validity and only its final interval repeats.
