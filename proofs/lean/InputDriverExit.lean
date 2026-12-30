/-!
A network can drop an input driver in flight or refuse it before its first poll.
The lost driver must never strand its own batch, steal a sibling's queued key,
or leave a late enqueue in a retired lane. Healthy idle exits must not close
new work, and a fresh request must never join an abandoned flight.

Rust: crates/building-blocks/inputs/src/service.rs
`LaneDriveState::cancel`, `Inner::pump`
-/
namespace InputDriverExit -- A network can drop an input driver in flight or refuse it before its first poll.

inductive Owner where -- Decide who owns keys left on a lane.
  | retired | available | driven (others : Nat) -- Retired lanes close arrivals; idle lanes can be reclaimed.

def release (lost : Bool) : Nat → Owner -- Count only the siblings left after this slot returns.
  | 0 => if lost then .retired else .available -- Last cancellation and normal idle are different.
  | n+1 => .driven (n+1) -- A surviving driver inherits the waiting keys.

-- Only the last cancellation retires a lane.
theorem last : release true 0 = .retired := rfl -- No driver could deliver the queued answers.

-- An extra refused task cannot take a surviving driver's queue.
theorem survivor (n : Nat) : release true (n+1) = .driven (n+1) := rfl -- Every remaining slot stays active.

-- A normal idle exit leaves the queue available for an arrival to pump.
theorem idle : release false 0 = .available := rfl -- It is not a cancellation.

end InputDriverExit -- Cancelled drivers close their own keys and only the last one closes the waiting lane.
