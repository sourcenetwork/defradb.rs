/-!
The event drainer receives a receipt before or after the events.
It must never leak a settled slot in either order, release one while hooks
are running, or lose or repeat an event when the slot is removed.

Rust: crates/engine/storage/src/backends/regolith/event_order.rs
`Drainer::apply_life`, `Drainer::complete`, `Drainer::forget`
-/
namespace LateReceipt -- The event drainer receives a receipt before or after the events.

structure Slot where -- Track both arrivals and the remaining work.
  received : Bool -- The store supplied a receipt.
  attached : Bool -- The binding supplied its events.
  hooks : Bool -- A caller may still have post-commit work.

def keep (s : Slot) := !(s.received && s.attached && !s.hooks) -- A pending obligation needs its slot.

-- A late receipt settles an already attached token.
theorem late (s : Slot) (a : s.attached = true) (h : s.hooks = false) : -- No callback can hold it back.
    keep {s with received := true} = false := by simp [keep, a, h] -- The receipt is the last arrival.

-- An early receipt has the same outcome after attachment.
theorem early (s : Slot) (r : s.received = true) : -- The store has finished.
    keep {s with attached := true, hooks := false} = false := by simp [keep, r] -- Handing over is enough.

-- No ordering of the inputs may release a running hook.
theorem holding (r a : Bool) : keep ⟨r, a, true⟩ = true := by simp [keep] -- Completion is still owed.

-- A hook completion also releases a fully paired token.
theorem finished : keep ⟨true, true, false⟩ = false := by rfl -- Both arrival orders agree.

end LateReceipt -- An attached token stays only until its receipt and hook completion arrive.
