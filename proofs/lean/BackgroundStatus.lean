-- Rust: crates/foundation/workers/src/pool/background.rs, spawn_background,
-- Background::is_finished, abort and poll. The daemon owns the abort channel;
-- the handle can observe its end without taking its completion.
namespace BackgroundStatus -- Observe a launch that has not yet been polled.

def finished (launched owned : Bool) : Bool := launched && !owned -- A running task retains its signal.

def observe (launched owned : Bool) (result : Nat) : Bool × Nat := -- Record status beside a saved outcome.
  (finished launched owned, result) -- A status check takes nothing from the handle.

-- Starting the daemon is not a terminal outcome.
theorem running : finished true true = false := rfl -- The daemon still owns the signal.

-- Once the launch settled and the task released its signal, no handle poll is needed.
theorem ended : finished true false = true := rfl -- Both conditions now hold.

-- Status inspection leaves the exact result available for the first await.
theorem retained (start live : Bool) (r : Nat) : (observe start live r).2 = r := rfl -- Status never consumes a completion.

end BackgroundStatus -- Native tests distinguish abort and worker shutdown.
