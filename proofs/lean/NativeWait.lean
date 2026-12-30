-- Rust: crates/foundation/workers/src/completion.rs, wait_timeout and block_on_timeout.
-- A native waiter first polls for a result. Only a representable deadline
-- can expire; a timeout past the end of the clock must not panic or wrap.
namespace NativeWait -- Clock readings are bounded natural numbers.

def deadline (now limit duration : Nat) : Option Nat := -- Model Instant::checked_add.
  if now + duration ≤ limit then some (now + duration) else none -- No representable end means unbounded.

def expired (ready : Bool) (atTime : Nat) (bound : Option Nat) : Bool := -- Poll before timing out.
  !ready && bound.any (fun stop => decide (stop ≤ atTime)) -- Missing bounds never expire.

-- A ready result always wins, even at a zero or overflowing timeout.
theorem readyWins (t : Nat) (bound : Option Nat) : expired true t bound = false := rfl -- Return the value first.

-- A duration beyond the clock cannot time out a pending task early.
theorem overflow (now limit duration t : Nat) (h : limit < now + duration) : -- The sum is too large.
    expired false t (deadline now limit duration) = false := by -- It must not become a small deadline.
  rw [deadline, if_neg (Nat.not_le_of_gt h)] -- Checked addition returns no bound.
  rfl -- No bound can be reached.

-- A pending task still times out when a finite deadline is reached.
theorem finite (now limit duration t : Nat) (fits : now + duration ≤ limit) : -- The deadline is representable.
    expired false t (deadline now limit duration) = decide (now + duration ≤ t) := by -- Compare against the exact sum.
  rw [deadline, if_pos fits] -- Checked addition keeps this bound.
  rfl -- The ordinary time comparison is unchanged.

end NativeWait -- The runtime tests exercise the real pool shutdown paths.
