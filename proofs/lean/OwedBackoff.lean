/-!
# OwedBackoff: a failing target waits a bounded, growing, jittered time

The story, in plain words. Work a write owes is done later by one drain task.
When a target's work fails, the task waits before it tries that target again.
The full wait starts at a first wait and doubles with each failure in a row,
but never goes past a cap, the sweep interval, because the sweep tries every
target by then anyway. The task then waits a random time between half the
full wait and all of it, so targets that failed together do not retry
together.

What must never happen:
* a wait longer than the cap, so a retry comes after the sweep it should beat
  (`full_le_cap`, `delay_le_cap`);
* a wait that shrinks as failures pile up, so a broken target is retried
  faster and faster (`full_mono`);
* a jittered wait outside half to all of the full wait (`half_le_pause`,
  `pause_le`);
* a first wait other than the first wait, capped (`full_one`).

Times are microseconds, modelled as natural numbers. Rust saturates the
product at `u64::MAX` before taking the cap; the cap is a `u64`, so taking
the cap of the exact product gives the same wait.

Rust anchors: `full`, `delay` and `FIRST` in
`crates/database/db/src/owed/backoff.rs`, and `Jitter::pause` in
`crates/building-blocks/inputs/src/retry.rs`.
-/

namespace OwedBackoff

-- The full wait after `failures` failed turns in a row: `first` doubled once
-- for each failure after the first (at most 32 times, as Rust caps the shift),
-- and never more than `cap`.
def full (first cap failures : Nat) : Nat :=
  -- The doubled wait, then the cap.
  min (first * 2 ^ (min (failures - 1) 32)) cap

-- `Jitter::pause`: half the full wait, plus a random draw `r` reduced to at
-- most the other half.
def pause (whole r : Nat) : Nat :=
  -- Half, then up to the rest.
  whole / 2 + r % (whole - whole / 2 + 1)

-- The wait the task actually takes: the full wait, jittered.
def delay (first cap failures r : Nat) : Nat :=
  -- Jitter the full wait.
  pause (full first cap failures) r

-- Promise: the full wait is never longer than the cap.
theorem full_le_cap (first cap failures : Nat) : full first cap failures ≤ cap := by
  -- The minimum is at most its second side.
  unfold full; exact Nat.min_le_right _ _

-- Promise: the full wait never shrinks as failures pile up.
theorem full_mono (first cap f g : Nat)
    -- Given at least as many failures,
    (h : f ≤ g) :
    -- the full wait is at least as long.
    full first cap f ≤ full first cap g := by
  -- Unfold to the minimum of a product and the cap.
  unfold full
  -- More failures give at least as many doublings.
  have hexp : min (f - 1) 32 ≤ min (g - 1) 32 := by omega
  -- So the power of two is at least as big,
  have hpow : 2 ^ (min (f - 1) 32) ≤ 2 ^ (min (g - 1) 32) :=
    Nat.pow_le_pow_right (by decide) hexp
  -- and so is the product with the first wait.
  have hmul : first * 2 ^ (min (f - 1) 32) ≤ first * 2 ^ (min (g - 1) 32) :=
    Nat.mul_le_mul_left first hpow
  -- Taking the same cap on both sides keeps the order.
  omega

-- Promise: after one failure the full wait is the first wait, capped.
theorem full_one (first cap : Nat) : full first cap 1 = min first cap := by
  -- No doubling yet: two to the power zero is one.
  simp [full]

-- Promise: a jittered wait is never longer than the full wait.
theorem pause_le (whole r : Nat) : pause whole r ≤ whole := by
  -- The draw is below the other half plus one.
  unfold pause
  -- A remainder is below what it divides by.
  have hr : r % (whole - whole / 2 + 1) < whole - whole / 2 + 1 :=
    Nat.mod_lt _ (by omega)
  -- So half plus the draw is at most the whole.
  omega

-- Promise: a jittered wait is at least half the full wait.
theorem half_le_pause (whole r : Nat) : whole / 2 ≤ pause whole r := by
  -- Half plus something is at least half.
  unfold pause; exact Nat.le_add_right _ _

-- Promise: the wait the task takes is never longer than the cap.
theorem delay_le_cap (first cap failures r : Nat) : delay first cap failures r ≤ cap := by
  -- The jitter stays under the full wait, which stays under the cap.
  unfold delay
  -- Chain the two promises above.
  exact Nat.le_trans (pause_le _ r) (full_le_cap first cap failures)

end OwedBackoff
