/-!
A caller can wait for either an individual job or one job in a batch.
An unbound wait must never ignore a free eligible peer. A bound job must
never steal peer room, a pending or cancelled wait must never hold room,
and one job must never reserve two places.

Rust: crates/foundation/workers/src/pool/routing.rs
`PoolShared::wait_for_room`, `PoolShared::admit_anywhere`
-/
namespace EligibleRoom -- A caller can wait for either an individual job or one job in a batch.

def choose (bound ownerFree peerFree : Bool) : Option Nat := -- Worker zero is the first choice, worker one its peer.
  if ownerFree then some 0 -- An available owner can run the job immediately.
  else if !bound && peerFree then some 1 -- Only an unbound target may use a free peer.
  else none -- No reservation while waiting.

-- A saturated pair cannot grant a place it does not have.
theorem full (bound : Bool) : choose bound false false = none := by -- Either kind of target may wait.
  cases bound <;> rfl -- Neither candidate has room.

-- A free peer is enough for an unbound job even if the first worker stays full.
theorem peer : choose false false true = some 1 := rfl -- The first choice does not own the wait.

-- A named worker keeps its ownership even after its peer frees a slot.
theorem bound (free : Bool) : choose true false free = none := by -- The peer may be full or free.
  cases free <;> rfl -- Only worker zero may run this job.

-- Even if both workers free room, one submission claims one place.
theorem single (bound : Bool) : choose bound true true = some 0 := by -- Both candidates can fit the job.
  cases bound <;> rfl -- Return exactly one owner.

end EligibleRoom -- Unbound waiters use the first eligible release without holding other slots.
