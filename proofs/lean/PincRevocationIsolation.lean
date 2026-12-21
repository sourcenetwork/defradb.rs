/-!
A node's disconnected peers and operator-revoked peers are separate lists.
A disconnect may replace its bounded queue, and a reconnect removes its peer
from that queue. Neither operation has permission to change the operator bars.
The existing DisconnectGate proof covers the queue's bound and eviction order;
this proof covers which state an operation is allowed to change.

Rust: crates/database/pinc/src/endpoint.rs Node::hang_up, handle, deny, allow.
-/
namespace PincRevocationIsolation

-- The two independent pieces of admission state; peer numbers stand for IDs.
structure State where
  -- The bounded disconnect queue supplied by DisconnectGate.
  blocked : List Nat
  -- The operator's revoked peers.
  revoked : List Nat

-- A disconnect replaces only its own queue, including any eviction it caused.
def disconnect (state : State) (nextQueue : List Nat) : State :=
  { state with blocked := nextQueue }

-- An explicit reconnect removes only its peer's disconnect entry.
def connect (state : State) (peer : Nat) : State :=
  { state with blocked := state.blocked.filter (· != peer) }

-- A denial puts the peer in the operator's table, not the disconnect queue.
def deny (state : State) (peer : Nat) : State :=
  { state with revoked := peer :: state.revoked }

-- Promise: a disconnect, even one that evicts an entry, changes no operator bar.
theorem disconnect_preserves_revocations (state : State) (nextQueue : List Nat) :
    (disconnect state nextQueue).revoked = state.revoked := by
  -- Only the blocked field is replaced.
  rfl

-- Promise: an explicit reconnect changes no operator bar.
theorem connect_preserves_revocations (state : State) (peer : Nat) :
    (connect state peer).revoked = state.revoked := by
  -- Filtering the blocked list leaves the revoked list unchanged.
  rfl

-- Promise: reconnecting after deny and disconnect leaves the denied peer barred.
theorem deny_then_disconnect_then_connect_stays_barred
    (state : State) (peer : Nat) (nextQueue : List Nat) :
    peer ∈ (connect (disconnect (deny state peer) nextQueue) peer).revoked := by
  -- The authorized denial remains the first entry through both queue operations.
  simp [connect, disconnect, deny]

-- Promise: reconnecting after disconnect and deny also leaves that peer barred.
theorem disconnect_then_deny_then_connect_stays_barred
    (state : State) (peer : Nat) (nextQueue : List Nat) :
    peer ∈ (connect (deny (disconnect state nextQueue) peer) peer).revoked := by
  -- The two operation orders have the same unchanged operator bar.
  simp [connect, disconnect, deny]

end PincRevocationIsolation
