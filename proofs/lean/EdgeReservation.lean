/-!
A worker pool may share busy worker CPUs, but not a network owner’s cores.
It must never seat workers or background work on reserved CPUs, accept a
stale plan after an edge races it, block pool sharing, or retain a dropped reservation.

Rust: crates/foundation/workers/src/placement/reserve.rs
`reserve`, `shared`
-/
namespace EdgeReservation -- A worker pool may share busy worker CPUs, but not a network owner’s cores.

inductive Owner where -- Tokens are exclusive to the network or counted for workers.
  | edge -- One live network reservation.
  | pools (count : Nat) -- Zero means free.

def claim : Owner → Option Owner -- Recheck the owner at the time a shared plan takes effect.
  | .edge => none -- No shared installation can overwrite this hold.
  | .pools n => some (.pools (n+1)) -- Add a pool to the shared CPU.

def release : Owner → Owner -- Return only the caller's hold.
  | .edge => .pools 0 -- No worker was allowed to join.
  | .pools n => .pools (n-1) -- Other workers retain their holds.

-- A stale worker plan cannot take a core after an edge claim wins.
theorem exclusive : claim .edge = none := by rfl -- The final acquisition fails.

-- Joining then leaving an ordinary shared hold preserves the original count.
theorem shared (n : Nat) : (claim (.pools n)).map release = some (.pools n) := by rfl -- Only the added pool leaves.

-- When the network owner exits its core becomes available again.
theorem released : claim (release .edge) = some (.pools 1) := by rfl -- The next pool acquires a free CPU.

end EdgeReservation -- Worker sharing respects exclusive network holds through installation and release.
