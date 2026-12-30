-- Rust: crates/foundation/workers/src/pool/deadline.rs, timeout_on.
-- Work has first refusal exactly once. After it yields, an already completed
-- timer ends the operation without letting the gated work run again.
namespace TimeoutOrder -- The second component counts work polls in this turn.

inductive Outcome where -- A timer or a work poll can settle the race.
  | pending -- Not yet ready.
  | work -- Work produced its value.
  | expired -- The timer fired.
  | stopped -- The timer lost its worker.

def turn (initial ready : Bool) (timer : Outcome) : Outcome × Nat := -- One caller poll.
  if initial && ready then (.work, 1) -- An immediately ready future wins.
  else match timer with -- No first-poll result is available.
    | .pending => (if ready then .work else .pending, 1) -- Work gets one chance while the timer waits.
    | result => (result, if initial then 1 else 0) -- Later timer completion prevents a second work poll.

-- A work result on the very first poll is returned even at a zero limit.
theorem first (t : Outcome) : turn true true t = (.work, 1) := rfl -- Timer not consulted.

-- A fired timer prevents a second work poll regardless of the gate.
theorem fired (ready : Bool) : turn false ready .expired = (.expired, 0) := rfl -- No late success.

-- A stopped timer carries its own error, not a timeout or work result.
theorem stopped (ready : Bool) : turn false ready .stopped = (.stopped, 0) := rfl -- Keep the cause.

-- Ready work still finishes if the timer is pending.
theorem early : turn false true .pending = (.work, 1) := rfl -- Poll it once.

end TimeoutOrder -- The manual clock checks the corresponding wake and drop.
