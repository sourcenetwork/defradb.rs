---- MODULE PincExplicitAdmission ----
\* An explicit dial hears a transport handshake before the remote application's
\* admission decision necessarily arrives. An admitted peer answers an identity
\* request on that same session. A refused peer closes it; that close can be late.
\* Neither a PeerConnected event nor successful ConnectPeers may precede the reply.
\* After a valid reply, a later close is a disconnect, not a failed admission.
\* Rust: crates/database/pinc/src/endpoint.rs Node::connection_checked;
\* crates/database/pinc/src/admission_probe.rs confirm_serving.
\* The REDs either skip the admission barrier or reject a later close after announcing admission.
EXTENDS Naturals

CONSTANT WaitForReply \* TRUE waits for the causal application response; FALSE plants the grace bug.
CONSTANT FailAfterAnnouncement \* TRUE plants the late-close failure after announcing admission.

VARIABLES
  allowed,    \* The remote's admission decision for this particular new session.
  heard,      \* The transport handshake has answered, not necessarily admission.
  probing,    \* The identity request has been sent.
  replied,    \* Its valid response arrived on the same session and stream.
  closed,     \* The connection ended before or after a valid reply.
  announced,  \* A PeerConnected event has been emitted for this new dial.
  returned,   \* ConnectPeers returned success.
  failed      \* A late close incorrectly turned an announced admission into failure.

\* The complete session-attempt state.
vars == <<allowed, heard, probing, replied, closed, announced, returned, failed>>

\* Explore admitted and refused peers, before any network response.
Init ==
  /\ allowed \in BOOLEAN       \* Either decision is possible.
  /\ heard = FALSE             \* No transport answer yet.
  /\ probing = FALSE           \* No request yet.
  /\ replied = FALSE           \* No application response yet.
  /\ closed = FALSE            \* No close yet.
  /\ announced = FALSE         \* No connected event yet.
  /\ returned = FALSE          \* No successful return yet.
  /\ failed = FALSE            \* No late failure yet.

\* A transport answer says the peer is alive, not that it admitted this node.
Hear ==
  /\ ~closed /\ ~heard         \* One answer while the attempt lives.
  /\ heard' = TRUE             \* Record that transport answer.
  /\ UNCHANGED <<allowed, probing, replied, closed, announced, returned, failed>>

\* Once heard, ask the existing identity service for a causal response.
Probe ==
  /\ heard /\ ~closed /\ ~probing \* One request on this session.
  /\ probing' = TRUE           \* The request is in flight.
  /\ UNCHANGED <<allowed, heard, replied, closed, announced, returned, failed>>

\* Only an admitted session reaches the remote's application service.
Reply ==
  /\ allowed /\ probing /\ ~closed /\ ~replied \* A response to this attempt.
  /\ replied' = TRUE           \* Admission is now observed, not inferred from time.
  /\ UNCHANGED <<allowed, heard, probing, closed, announced, returned, failed>>

\* A refusal's close may arrive at any time after the handshake was heard.
Refuse ==
  /\ ~allowed /\ heard /\ ~closed \* The refused session ends eventually.
  /\ closed' = TRUE            \* No connected event may be emitted afterward.
  /\ UNCHANGED <<allowed, heard, probing, replied, announced, returned, failed>>

\* A silent peer cannot keep the admission request waiting forever.
Deadline ==
  /\ probing /\ ~replied /\ ~closed \* The request has no response.
  /\ closed' = TRUE            \* End the attempt rather than report success.
  /\ UNCHANGED <<allowed, heard, probing, replied, announced, returned, failed>>

\* An admitted connection can close while its connected event waits for room.
CloseAfterReply ==
  /\ replied /\ ~closed        \* A valid admission has already been observed.
  /\ closed' = TRUE            \* Closing does not undo that observation.
  /\ UNCHANGED <<allowed, heard, probing, replied, announced, returned, failed>>

\* Register and announce only after the reply; the RED allows a grace expiry instead.
Announce ==
  /\ heard /\ (~closed \/ replied) /\ ~announced \* A reply remains admission after a close.
  /\ (WaitForReply => replied) \* The production admission barrier.
  /\ announced' = TRUE         \* The application sees PeerConnected.
  /\ UNCHANGED <<allowed, heard, probing, replied, closed, returned, failed>>

\* A successful explicit dial follows the connection announcement.
Return ==
  /\ announced /\ ~returned /\ ~failed \* Complete the admitted dial once.
  /\ IF FailAfterAnnouncement /\ closed \* The RED rechecks closure too late.
        THEN /\ failed' = TRUE \* It reports failure after admitting the dial.
             /\ UNCHANGED returned \* No successful result reaches the caller.
        ELSE /\ returned' = TRUE \* A later close is a separate disconnect.
             /\ UNCHANGED failed \* The admitted dial does not become an error.
  /\ UNCHANGED <<allowed, heard, probing, replied, closed, announced>>

\* Network delivery and the caller may interleave in any order permitted above.
Next == Hear \/ Probe \/ Reply \/ Refuse \/ Deadline \/ CloseAfterReply \/ Announce \/ Return

\* All such histories, including idle steps.
Spec == Init /\ [][Next]_vars

\* Promise: no new connected event precedes the session's application response.
INV_AnnouncedAfterAdmission == announced => replied
\* Promise: ConnectPeers cannot succeed merely because a close has not arrived yet.
INV_SuccessAfterAdmission == returned => replied
\* Promise: a close after admission never turns a connected announcement into an error.
INV_AnnouncementIsNotFailed == ~failed
====
