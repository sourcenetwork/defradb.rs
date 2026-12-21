---- MODULE StreamLimit ----
\* The story. Each registered stream protocol declares the most streams one
\* peer may hold open at once. When a peer opens a stream for a protocol, the
\* node takes a slot for that peer and protocol before reading the request and
\* before starting a handler. If the peer already holds the limit, the stream
\* is refused busy and no handler starts. A slot stays held while the handler
\* runs and is released only when the handler returns. Peers and protocols
\* keep separate counts: one peer at its limit does not block another peer, and
\* one protocol at its limit does not block another protocol.
\*
\* What can happen: peers open streams up to MaxStreams for a protocol; an
\* admitted stream's handler returns.
\*
\* What must never happen: one peer runs more than Limit handlers of a
\* protocol at once (INV_ActiveWithinLimit); a refused stream starts a handler
\* (INV_ExcessNotServed); or opened, active, returned and refused counts stop
\* adding up (INV_Accounting).
\*
\* Code this models:
\*   crates/database/pinc/src/stream_protocols.rs StreamProtocol::validate,
\*     Registered::acquire_stream, ProtocolStreams::acquire, ProtocolStreamLease;
\*   crates/database/pinc/src/serve.rs Node::serve_stream, serve_protocol.
EXTENDS Naturals, FiniteSets

CONSTANTS
  Peers,       \* the peers that may open streams
  Protocols,   \* the registered protocols in the model
  Limit,       \* the most active handlers one peer may hold for one protocol
  MaxStreams,  \* the most opens each peer/protocol pair attempts in this run
  Mode         \* "Limit": check the cap; "NoLimit": the bug that admits past it

VARIABLES
  opened,      \* streams a peer asked to open, per peer and protocol
  active,      \* admitted handlers still running, per peer and protocol
  served,      \* handlers ever started, per peer and protocol
  refused,     \* streams refused busy with no handler, per peer and protocol
  returned     \* handlers that returned and released their slot

\* Every (peer, protocol) pair has its own count.
Lanes == Peers \X Protocols

\* All the variables, for stuttering steps.
vars == <<opened, active, served, refused, returned>>

\* Nothing has happened yet: every count is zero for every lane.
Init == /\ opened = [l \in Lanes |-> 0]
        /\ active = [l \in Lanes |-> 0]
        /\ served = [l \in Lanes |-> 0]
        /\ refused = [l \in Lanes |-> 0]
        /\ returned = [l \in Lanes |-> 0]

\* Peer p opens one stream for protocol q. The guard stops after MaxStreams
\* attempts. In limit mode, a stream at or past Limit is refused busy before
\* any handler starts; the bug admits it and active rises past Limit.
Open(p, q) ==
  LET lane == <<p, q>> IN
  /\ opened[lane] < MaxStreams
  /\ opened' = [opened EXCEPT ![lane] = opened[lane] + 1]
  /\ IF Mode = "Limit" /\ active[lane] >= Limit
     THEN /\ refused' = [refused EXCEPT ![lane] = refused[lane] + 1]
          /\ UNCHANGED <<active, served, returned>>
     ELSE /\ active' = [active EXCEPT ![lane] = active[lane] + 1]
          /\ served' = [served EXCEPT ![lane] = served[lane] + 1]
          /\ UNCHANGED <<refused, returned>>

\* A running handler returns: its slot is released and the returned count
\* rises. No open, served or refused count changes.
Return(p, q) ==
  LET lane == <<p, q>> IN
  /\ active[lane] > 0
  /\ active' = [active EXCEPT ![lane] = active[lane] - 1]
  /\ returned' = [returned EXCEPT ![lane] = returned[lane] + 1]
  /\ UNCHANGED <<opened, served, refused>>

\* Every step the system can take.
Next == \E p \in Peers : \E q \in Protocols : Open(p, q) \/ Return(p, q)

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Every variable holds a value of its kind.
INV_TypeOK == /\ opened \in [Lanes -> 0..MaxStreams]
              /\ active \in [Lanes -> 0..MaxStreams]
              /\ served \in [Lanes -> 0..MaxStreams]
              /\ refused \in [Lanes -> 0..MaxStreams]
              /\ returned \in [Lanes -> 0..MaxStreams]

\* No peer holds more than Limit active handlers for one protocol.
INV_ActiveWithinLimit ==
  \A p \in Peers : \A q \in Protocols : active[<<p, q>>] <= Limit

\* Every attempted stream is either still active, returned, or refused busy.
INV_Accounting ==
  \A p \in Peers : \A q \in Protocols :
    opened[<<p, q>>] = active[<<p, q>>] + returned[<<p, q>>] + refused[<<p, q>>]

\* A handler starts only for an admitted stream, and a return corresponds to a
\* handler that started.
INV_ExcessNotServed ==
  \A p \in Peers : \A q \in Protocols :
    served[<<p, q>>] = active[<<p, q>>] + returned[<<p, q>>]
====
