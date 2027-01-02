/-!
A retry caller returns a scoped transaction and its callbacks. A retained
reader or a foreign handle can prevent the return. The storage worker must
never mask the refusal, commit a stand-in, lose or duplicate either kind
of abort callback, or abort an otherwise successful return.

Rust: crates/engine/storage/src/backends/regolith/retry.rs
`RegolithRetryTxn::finish_attempt_io`, `run_attempt`
-/
namespace ScopedReturn -- A retry caller returns a scoped transaction and its callbacks. A retained

inductive Decision where -- A retry transaction must get its original handle back.
  | reject | accept -- Only the accepted return can commit.

def handoff (sameBackend released : Bool) : Decision := -- Check ownership before accepting the handle.
  if sameBackend && released then .accept else .reject -- No retained reader may still share it.

def ends : Decision → Nat × Nat × Nat -- Count synchronous aborts, asynchronous aborts and commits in that order.
  | .reject => (1, 1, 0) -- Give the rejected registration bundle to the abort path once.
  | .accept => (0, 0, 1) -- The clean attempt commits normally.

-- A held iterator makes the original handle unavailable even on the right backend.
theorem retained : ends (handoff true false) = (1, 1, 0) := rfl -- Neither kind of abort gets lost.

-- A foreign handle never transfers callback ownership to a new attempt.
theorem foreignHandle (released : Bool) : ends (handoff false released) = (1, 1, 0) := rfl -- Reject before testing readers.

-- Dropping the last iterator allows this otherwise successful attempt to commit.
theorem returned : ends (handoff true true) = (0, 0, 1) := rfl -- Do not dispatch aborts on success.

end ScopedReturn -- Each returned bundle has one owner and one outcome.
