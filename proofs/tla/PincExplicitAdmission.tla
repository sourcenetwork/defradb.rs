---- MODULE PincExplicitAdmission ----
\* An explicit dial hears a transport handshake before the remote application's
\* admission decision necessarily arrives. An admitted peer answers an identity
\* request on that same session. A refused peer closes it; that close can be late.
\* Neither a PeerConnected event nor successful ConnectPeers may precede the reply.
\* Rust: crates/database/pinc/src/endpoint.rs Node::connection_checked;
\* crates/database/pinc/src/admission_probe.rs confirm_serving.
\* The REDs treat an elapsed grace period as a reply, which cannot prove admission.
EXTENDS Naturals

CONSTANT WaitForReply \* TRUE waits for the causal application response; FALSE plants the grace bug.

VARIABLES
  allowed,    \* The remote's admission decision for this particular new session.
  heard,      \* The transport handshake has answered, not necessarily admission.
  probing,    \* The identity request has been sent.
  replied,    \* Its valid response arrived on the same session and stream.
  closed,     \* A refusal or the deadline ended this attempt.
  announced,  \* A PeerConnected event has been emitted for this new dial.
  returned    \* ConnectPeers returned success.

\* The complete session-attempt state.
vars == <<allowed, heard, probing, replied, closed, announced, returned>>

\* Explore admitted and refused peers, before any network response.
Init ==
  /\ allowed \in BOOLEAN       \* Either decision is possible.
  /\ heard = FALSE             \* No transport answer yet.
  /\ probing = FALSE           \* No request yet.
  /\ replied = FALSE           \* No application response yet.
  /\ closed = FALSE            \* No close yet.
  /\ announced = FALSE         \* No connected event yet.
  /\ returned = FALSE          \* No successful return yet.

\* A transport answer says the peer is alive, not that it admitted this node.
Hear ==
  /\ ~closed /\ ~heard         \* One answer while the attempt lives.
  /\ heard' = TRUE             \* Record that transport answer.
  /\ UNCHANGED <<allowed, probing, replied, closed, announced, returned>>

\* Once heard, ask the existing identity service for a causal response.
Probe ==
  /\ heard /\ ~closed /\ ~probing \* One request on this session.
  /\ probing' = TRUE           \* The request is in flight.
  /\ UNCHANGED <<allowed, heard, replied, closed, announced, returned>>

\* Only an admitted session reaches the remote's application service.
Reply ==
  /\ allowed /\ probing /\ ~closed /\ ~replied \* A response to this attempt.
  /\ replied' = TRUE           \* Admission is now observed, not inferred from time.
  /\ UNCHANGED <<allowed, heard, probing, closed, announced, returned>>

\* A refusal's close may arrive at any time after the handshake was heard.
Refuse ==
  /\ ~allowed /\ heard /\ ~closed \* The refused session ends eventually.
  /\ closed' = TRUE            \* No connected event may be emitted afterward.
  /\ UNCHANGED <<allowed, heard, probing, replied, announced, returned>>

\* A silent peer cannot keep the admission request waiting forever.
Deadline ==
  /\ probing /\ ~replied /\ ~closed \* The request has no response.
  /\ closed' = TRUE            \* End the attempt rather than report success.
  /\ UNCHANGED <<allowed, heard, probing, replied, announced, returned>>

\* Register and announce only after the reply; the RED allows a grace expiry instead.
Announce ==
  /\ heard /\ ~closed /\ ~announced \* This is the new connection's first event.
  /\ (WaitForReply => replied) \* The production admission barrier.
  /\ announced' = TRUE         \* The application sees PeerConnected.
  /\ UNCHANGED <<allowed, heard, probing, replied, closed, returned>>

\* A successful explicit dial follows the connection announcement.
Return ==
  /\ announced /\ ~closed /\ ~returned \* The dial succeeded once.
  /\ returned' = TRUE          \* Return success to ConnectPeers.
  /\ UNCHANGED <<allowed, heard, probing, replied, closed, announced>>

\* Network delivery and the caller may interleave in any order permitted above.
Next == Hear \/ Probe \/ Reply \/ Refuse \/ Deadline \/ Announce \/ Return

\* All such histories, including idle steps.
Spec == Init /\ [][Next]_vars

\* Promise: no new connected event precedes the session's application response.
INV_AnnouncedAfterAdmission == announced => replied
\* Promise: ConnectPeers cannot succeed merely because a close has not arrived yet.
INV_SuccessAfterAdmission == returned => replied
====
