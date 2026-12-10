---- MODULE SagaxPlanSharing ----
\* The story, in plain words.
\*
\* Every node compiles the queries its own clients send often enough to be worth
\* it. Compiling costs time, so a node that has just compiled a query for its own
\* use tells its peers the shape of that query. A peer that hears a shape it does
\* not have yet compiles it too, and is ready when the same query arrives.
\* "Prepare" below means: compile a shape because the node's own queries asked.
\*
\* Who acts: nodes. A node can prepare a shape itself (a client sent it that
\* query), tell its peers about a shape, and hear a shape a peer told it.
\*
\* What can happen: two nodes can prepare the same shape before either hears
\* from the other, messages arrive in any order, and a node can hear a shape it
\* already has.
\*
\* What must never happen: a node tells its peers about a shape it only heard
\* from a peer. Its peers would hear it and tell it back, and the nodes would
\* keep passing the same shape around for ever.
\*
\* The guard: a node tells its peers only about a shape it prepared itself.
\*
\* crates/engine/query/src/sagax_bridge/sharing.rs should_share picks what a node
\* tells (a shape compiled after the node ran it itself), and accept_peer_plan in
\* the same file keeps what it hears.

\* Nodes: the nodes. Shapes: the query shapes. OnlyOwn: TRUE keeps the guard,
\* FALSE removes it.
CONSTANTS Nodes, Shapes, OnlyOwn

\* prepared: for each node, the shapes it prepared itself.
\* heard: for each node, the shapes it keeps because a peer told it.
\* told: for each node, the shapes it has told its peers about.
\* wire: the messages on their way, each one <<sender, receiver, shape>>.
VARIABLES prepared, heard, told, wire

\* All variables together, for "nothing else changes".
vars == <<prepared, heard, told, wire>>

\* At the start nobody has any shape, nobody told anything, nothing is on its way.
Init == /\ prepared = [n \in Nodes |-> {}]
        /\ heard = [n \in Nodes |-> {}]
        /\ told = [n \in Nodes |-> {}]
        /\ wire = {}

\* The shapes a node has, however it got them.
Has(n) == prepared[n] \cup heard[n]

\* A client sends node n a query of shape s that n does not have: n prepares it itself.
\* A shape n already has is found ready, so nothing is prepared again.
Prepare(n, s) == /\ s \notin Has(n)
                 /\ prepared' = [prepared EXCEPT ![n] = @ \cup {s}]
                 /\ UNCHANGED <<heard, told, wire>>

\* The shapes node n may tell its peers about. With the guard: only the ones it
\* prepared itself. Without it: everything it has, heard ones included.
MayTell(n) == IF OnlyOwn THEN prepared[n] ELSE Has(n)

\* Node n tells every other node about shape s, once: one message per peer.
Tell(n, s) == /\ s \in MayTell(n)
              /\ s \notin told[n]
              /\ told' = [told EXCEPT ![n] = @ \cup {s}]
              /\ wire' = wire \cup {<<n, m, s>> : m \in Nodes \ {n}}
              /\ UNCHANGED <<prepared, heard>>

\* A message arrives. A shape the receiver does not have is kept as heard; one it
\* already has changes nothing. Either way the message is gone.
Hear(msg) == /\ msg \in wire
             /\ wire' = wire \ {msg}
             /\ heard' = [heard EXCEPT ![msg[2]] =
                             IF msg[3] \in Has(msg[2]) THEN @ ELSE @ \cup {msg[3]}]
             /\ UNCHANGED <<prepared, told>>

\* Any node may take any step at any time, and any message may arrive at any time.
Next == \/ \E n \in Nodes, s \in Shapes : Prepare(n, s) \/ Tell(n, s)
        \/ \E msg \in wire : Hear(msg)

\* The whole behaviour: start, then steps in any order.
Spec == Init /\ [][Next]_vars

\* Promise: a node tells its peers only about shapes it prepared itself.
INV_OnlyOwnShapesAreTold == \A n \in Nodes : told[n] \subseteq prepared[n]

\* Promise: a node never holds one shape both as prepared and as heard, so a shape
\* is counted once.
INV_PreparedOrHeardNotBoth == \A n \in Nodes : prepared[n] \cap heard[n] = {}

====
