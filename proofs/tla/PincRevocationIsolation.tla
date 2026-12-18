---- MODULE PincRevocationIsolation ----
\* A node keeps a bounded disconnect queue and a separate operator revocation
\* table. Disconnecting, explicitly reconnecting, or evicting an old disconnect
\* must not add or lift an operator bar. Only deny and authorized allow do that.
\* Rust: crates/database/pinc/src/endpoint.rs Node::hang_up, handle, deny, allow.
\* Each RED plants one of the three ways these tables used to interfere.
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  Peers,              \* Two peers suffice to evict one from a one-entry queue.
  Capacity,           \* How many explicit disconnects the queue keeps.
  DisconnectRevokes,  \* The bug: a disconnect also inserts an operator bar.
  ConnectLifts,       \* The bug: an explicit connect also lifts an operator bar.
  EvictionLifts       \* The bug: evicting a disconnect also lifts an operator bar.

VARIABLES
  blocked,            \* Oldest-first queue of distinct disconnected peers.
  revoked,            \* The implementation's operator revocation table.
  operatorRevoked     \* The bars the operator actually placed, kept separately as the oracle.

\* The complete state changed by an operation.
vars == <<blocked, revoked, operatorRevoked>>

\* Remove this peer from its disconnect queue without changing other peers' order.
Without(p) == SelectSeq(blocked, LAMBDA entry: entry # p)

\* A fresh node has no disconnects and no operator bars.
Init ==
  /\ blocked = <<>>                        \* No peer was disconnected yet.
  /\ revoked = {}                          \* No actual bar exists.
  /\ operatorRevoked = {}                  \* The operator placed none.

\* An operator denial updates both the real table and its independent oracle.
Deny(p) ==
  /\ revoked' = revoked \cup {p}            \* Bar this peer.
  /\ operatorRevoked' = operatorRevoked \cup {p} \* Remember the authorized decision.
  /\ UNCHANGED blocked                     \* A denial is not a disconnect entry.

\* Only an authorized allow may undo an operator denial.
Allow(p) ==
  /\ revoked' = revoked \ {p}               \* Lift the actual bar.
  /\ operatorRevoked' = operatorRevoked \ {p} \* Record the authorized lift.
  /\ UNCHANGED blocked                     \* This operation does not lift a disconnect.

\* A new disconnect evicts the oldest only when the queue is already full.
Disconnect(p) ==
  LET fresh == p \notin {blocked[i] : i \in 1..Len(blocked)}
      evicts == fresh /\ Len(blocked) = Capacity
      evicted == IF evicts THEN {Head(blocked)} ELSE {}
      inserted == IF ~fresh THEN blocked
                  ELSE IF evicts THEN Append(Tail(blocked), p) ELSE Append(blocked, p)
  IN
  /\ blocked' = inserted                    \* Only the disconnect queue should change.
  /\ revoked' = (IF DisconnectRevokes THEN revoked \cup {p} ELSE revoked)
                 \ (IF EvictionLifts THEN evicted ELSE {}) \* RED-only interference.
  /\ UNCHANGED operatorRevoked              \* The operator authorized no bar change.

\* An explicit reconnect lifts its disconnect, not a denial placed by the operator.
Connect(p) ==
  /\ p \in {blocked[i] : i \in 1..Len(blocked)} \* It can lift a remembered disconnect.
  /\ blocked' = Without(p)                  \* Remove that disconnect.
  /\ revoked' = IF ConnectLifts THEN revoked \ {p} ELSE revoked \* RED-only bar lift.
  /\ UNCHANGED operatorRevoked              \* Connecting carries no revoke authority.

\* Either peer may be denied, allowed, disconnected or explicitly reconnected.
Next == \E p \in Peers : Deny(p) \/ Allow(p) \/ Disconnect(p) \/ Connect(p)

\* Any sequence of these operations, with idle steps allowed.
Spec == Init /\ [][Next]_vars

\* Promise: only operator deny and authorized allow change the operator bar.
INV_OperatorOwnsRevocation == revoked = operatorRevoked

\* Promise: the disconnect queue never exceeds its own capacity.
INV_DisconnectBound == Len(blocked) <= Capacity
====
