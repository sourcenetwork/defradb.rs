/-!
A caller may request a drain while a job is waiting, then drop the last handle.
The handle must never cancel that drain or undo an earlier explicit abandonment.
Without a drain request, final drop must still stop an unfinished job immediately.

Rust: crates/foundation/workers/src/pool/mod.rs PoolShared::shutdown, Handle::drop
-/
namespace FinalHandle -- Observe a waiting job at the instant its last pool handle disappears.

def abandoned (closing forced : Bool) : Bool := forced || !closing -- Only the initiator of close forces a stop on drop.

-- If shutdown already started, the old force flag is the entire decision.
theorem drain (forced : Bool) : abandoned true forced = forced := by -- A prior deadline or abandonment is final.
  cases forced <;> rfl -- Check both a live waiter and a previously stopped waiter.

-- A pool dropped without a request never waits on its outstanding job.
theorem stop (forced : Bool) : abandoned false forced = true := by -- The last handle initiates shutdown.
  cases forced <;> rfl -- A second stop cannot restore the job.

end FinalHandle -- No ownership assumption about the completion handle.
