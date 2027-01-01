-- Rust: crates/foundation/workers/src/pool/deadline.rs, delay_on;
-- crates/foundation/workers/src/worker/timers.rs, Sleep::poll and sleep_until.
-- The task carries a saturated absolute tick, not a fresh wait at dispatch.
namespace TimerDispatch -- All ticks are in the selected pool's clock domain.

def due (start wait cap : Nat) : Nat := min cap (start + wait) -- Match the saturating addition.

-- Before expiry, dispatch can consume time but cannot extend the deadline.
theorem remaining (start wait cap now : Nat) (early : now ≤ due start wait cap) : -- The deadline has not passed.
    now + (due start wait cap - now) = due start wait cap := by -- Waiting out the remainder lands on the original tick.
  exact Nat.add_sub_of_le early -- Recover the absolute tick without an extra queue interval.

-- At or past expiry the timer is ready without another clock advance.
theorem expired (start wait cap now : Nat) (late : start + wait ≤ now) : -- Dispatch took the entire interval.
    due start wait cap ≤ now := by -- A poll must return immediately.
  exact Nat.le_trans (Nat.min_le_right _ _) late -- Saturation can only shorten the representable delay.

-- A delay beyond the clock limit must not wrap to an earlier tick.
theorem saturated (start wait cap : Nat) (overflow : cap ≤ start + wait) : -- The sum reaches the maximum.
    due start wait cap = cap := by -- Hold the last representable deadline.
  exact Nat.min_eq_left overflow -- Select the smaller operand.

end TimerDispatch -- Native tests exercise both dispatch routes.
