------------------------- MODULE IrohIdentityProgress -------------------------
\* Story: a node has one authenticated Iroh peer. A failed gossip heal closes the
\* old path. The peer starts a new process with the same endpoint key, reconnects,
\* and immediately opens an identity stream. The connection's PeerConnected event
\* may be waiting on a full completion lane. The identity handler must not wait for
\* that event: stream dispatch belongs to the connection pump, which starts first.
\* What must never happen: a reconnect leaves an identity request waiting forever
\* solely because the lifecycle announcement is backpressured.
\*
\* Code: crates/database/p2p/src/iroh/endpoint_streams.rs adopt_new_connection,
\* handle_connection_streams, serve_connection_streams and dispatch_stream;
\* endpoint_rpc.rs handle_request_response.
\* PumpStartsBeforeAnnouncement models where the stream pump is started relative to
\* the lifecycle announcement. AnnouncementCanFinish models whether the completion
\* lane drains. PumpExitWaitsAnnouncement models the old join that kept a closed
\* connection counted until its PeerConnected event could be queued. The other
\* variables are the healed path, its pump, and one identity request and reply.
EXTENDS TLC
\* Each switch is a safeguard the RED configuration can remove.
CONSTANTS PumpStartsBeforeAnnouncement, AnnouncementCanFinish, PumpExitWaitsAnnouncement
\* oldPath and pathOpen describe the path before and after the peer reconnects.
\* pumpStarted says whether the connection's stream pump is running.
\* announcementPending and announcementSent describe the parked PeerConnected event.
\* identityRequested and identityServed describe the peer's identity challenge.
\* pathClosed and released say whether the pump has finished cleaning up the path.
VARIABLES oldPath, pathOpen, pumpStarted, announcementPending, announcementSent,
          identityRequested, identityServed, pathClosed, released
\* Every variable, for stuttering steps.
vars == <<oldPath, pathOpen, pumpStarted, announcementPending, announcementSent,
          identityRequested, identityServed, pathClosed, released>>
\* The old path is healthy, no new path exists, no pump runs, and no request exists.
Init == /\ oldPath = TRUE
        /\ pathOpen = FALSE
        /\ pumpStarted = FALSE
        /\ announcementPending = FALSE
        /\ announcementSent = FALSE
        /\ identityRequested = FALSE
        /\ identityServed = FALSE
        /\ pathClosed = FALSE
        /\ released = FALSE
\* Gossip-heal exhaustion closes the old authenticated path.
DropHealedPath == /\ oldPath
                  /\ ~pathOpen
                  /\ oldPath' = FALSE
                  /\ UNCHANGED <<pathOpen, pumpStarted, announcementPending,
                                  announcementSent, identityRequested, identityServed,
                                  pathClosed, released>>
\* The restarted peer reconnects under the same endpoint identity.
\* A pump-first implementation starts stream service immediately; the old
\* announce-first implementation leaves it stopped until the announcement finishes.
Reconnect == /\ ~oldPath
             /\ ~pathOpen
             /\ ~released
             /\ ~announcementPending
             /\ ~announcementSent
             /\ pathOpen' = TRUE
             /\ pumpStarted' = PumpStartsBeforeAnnouncement
             /\ announcementPending' = TRUE
             /\ pathClosed' = FALSE
             /\ UNCHANGED <<oldPath, announcementSent, identityRequested,
                             identityServed, released>>
\* The peer opens an identity stream on the reconnected path.
\* This action is independent of the lifecycle announcement.
RequestIdentity == /\ pathOpen
                   /\ ~identityRequested
                   /\ identityRequested' = TRUE
                   /\ UNCHANGED <<oldPath, pathOpen, pumpStarted,
                                   announcementPending, announcementSent,
                                   identityServed, pathClosed, released>>
\* The connection pump answers the authenticated identity stream.
\* It can do so only after the pump started; it never waits for PeerConnected.
ServeIdentity == /\ pathOpen
                 /\ pumpStarted
                 /\ identityRequested
                 /\ ~identityServed
                 /\ identityServed' = TRUE
                 /\ UNCHANGED <<oldPath, pathOpen, pumpStarted,
                                 announcementPending, announcementSent,
                                 identityRequested, pathClosed, released>>
\* The completion lane may drain and release the parked PeerConnected event.
\* An announce-first implementation only starts its pump at this point.
Announce == /\ announcementPending
            /\ AnnouncementCanFinish
            /\ announcementPending' = FALSE
            /\ announcementSent' = TRUE
            /\ pumpStarted' = TRUE
\* The peer may disconnect before its identity request or after the request is
\* answered. An outstanding challenge keeps the path open while the peer waits.
ClosePath == /\ pathOpen
             /\ (~identityRequested \/ identityServed)
             /\ pathOpen' = FALSE
             /\ pathClosed' = TRUE
             /\ UNCHANGED <<oldPath, pumpStarted, announcementPending,
                             announcementSent, identityRequested, identityServed,
                             released>>
\* The pump releases a closed path. The fixed pump does so whether or not its
\* PeerConnected announcement is still parked; the old join waited for the event.
PumpExit == /\ pathClosed
            /\ ~released
            /\ (~announcementPending \/ ~PumpExitWaitsAnnouncement)
            /\ released' = TRUE
            /\ UNCHANGED <<oldPath, pathOpen, pumpStarted, announcementPending,
                            announcementSent, identityRequested, identityServed, pathClosed>>
\* Any enabled action may run next.
Next == DropHealedPath \/ Reconnect \/ RequestIdentity \/ ServeIdentity \/
        Announce \/ ClosePath \/ PumpExit
\* The behavior starts from Init, and weak fairness keeps an enabled next action
\* from being postponed forever.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)
\* Every identity request on a reconnected path is eventually answered.
IdentityProgress == (identityRequested /\ pathOpen) ~> identityServed
\* Every closed path is eventually released by its pump.
ReleaseAfterClose == pathClosed ~> released
=============================================================================
