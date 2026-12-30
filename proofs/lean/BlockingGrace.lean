/-!
A native runtime owner drains work and then stops. A blocking callback
can still be running. The owner must never skip the remaining grace,
start a queued callback after stop, wait past the deadline, grant a new
window to each runtime, or change the drain report.

Rust: crates/foundation/edge/src/platform/native.rs
`Rt::blocking`, `BlockingJob::run`, `own`
-/
namespace BlockingGrace -- A native runtime owner drains work and then stops. A blocking callback

def left (grace spent : Nat) := grace - spent -- Each step uses the same stop budget.

def wait (grace spent untilReturn : Nat) := min (left grace spent) untilReturn -- Stop at return or expiry.

-- A blocking callback that finishes in time must finish before the owner answers.
theorem within (g s r : Nat) (h : s + r ≤ g) : wait g s r = r := by -- The callback still fits in the budget.
  unfold wait left -- Subtract the time already taken by runtime stop.
  omega -- The remaining time covers the callback.

-- An overrun cannot charge the caller for a second grace interval.
theorem expires (g s r : Nat) (h : g ≤ s + r) : wait g s r = g - s := by -- Only unspent time can be used.
  unfold wait left -- A natural-number difference never goes negative.
  omega -- The deadline wins over late completion.

-- No stop time remains once the runtime has used the entire budget.
theorem spent (g s r : Nat) (h : g ≤ s) : wait g s r = 0 := by -- The owner must answer now.
  unfold wait left -- The remaining allowance is zero.
  omega -- Even a held callback cannot extend shutdown.

end BlockingGrace -- A running callback and runtime teardown share one stop deadline.
