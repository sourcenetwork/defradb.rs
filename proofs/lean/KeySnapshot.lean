/-!
A router finds the keyed owner stalled. The monitor can change a peer's health
while the router picks a replacement. An ordinal selected from a nonempty list
must never disappear because the router checked health a second time.

Rust: crates/foundation/workers/src/pool/routing.rs PoolShared::key_worker, fallback
-/
namespace KeySnapshot -- Peer numbers are local to the owner's node.

def pick (home : Nat) (seen : List Nat) (i : Nat) : Nat := -- Use the list observed during this one decision.
  seen[i]?.getD home -- No candidate leaves the job on its owner.

-- A valid ordinal still names the same peer after the monitor advances.
theorem present (home : Nat) (seen : List Nat) (i : Nat) (h : i < seen.length) : -- Spread bounds the ordinal by this list's size.
    pick home seen i = seen[i] := by -- Look up the same list, with no second health pass.
  simp [pick, h] -- The in-range lookup cannot default to home.

-- When the snapshot is empty, the original worker retains ownership.
theorem empty (home : Nat) : pick home [] 0 = home := by -- Spread returns zero at length zero.
  rfl -- There is no peer to look up.

-- A changed observation only affects the next choice, never an earlier ordinal.
theorem shortened : pick 0 [1,2] 1 = 2 ∧ pick 0 [1] 0 = 1 := by -- The same hash gives ordinal one then zero.
  exact ⟨rfl,rfl⟩ -- Neither nonempty selection sends work to the stuck owner.

end KeySnapshot -- One selection observes each candidate at most once.
