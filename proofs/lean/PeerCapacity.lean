/-!
The monitor tries to move a stalled worker's queued job. The lightest peer may
have spare slots but no bytes. The monitor must never leave movable work behind
when a later eligible peer accepts it, or split a key across fallback workers.

Rust: crates/foundation/workers/src/pool/routing.rs PoolShared::reroute
-/
namespace PeerCapacity -- True means one healthy peer can admit this whole job.

def moveTo (keyed : Bool) (first rest : Option Nat) : Option Nat := -- An admission names the worker that owns both permits.
  if keyed then first else first.orElse (fun _ => rest) -- Try another only for movable, unkeyed work.

-- An unkeyed job uses the next successful admission if its preferred peer refused it.
theorem retry (rest : Option Nat) : moveTo false none rest = rest := by -- None means the job stays put.
  rfl -- The first failure transfers no permits.

-- A successful first admission always wins, regardless of later spare capacity.
theorem preferred (keyed : Bool) (peer : Nat) (rest : Option Nat) : -- Consider either job kind.
    moveTo keyed (some peer) rest = some peer := by -- One owner only.
  cases keyed <;> rfl -- Neither path consults a second successful admission.

-- A keyed job never leaks onto the next peer when its designated fallback is full.
theorem affinity (rest : Option Nat) : moveTo true none rest = none := by -- The source keeps the job.
  rfl -- A key permits no second choice.

end PeerCapacity -- Each destination is the owner of the acquired admission.
