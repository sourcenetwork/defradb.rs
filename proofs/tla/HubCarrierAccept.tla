---- MODULE HubCarrierAccept ----
\* The story. A hub has listeners; each listener takes one connection at a
\* time. Taking a connection means: find out what the peer speaks (the
\* WebSocket upgrade, or a raw TCP carrier), then hand it to the relay role,
\* which keeps it in a carrier slot. Some connections are still in their
\* handshake; some are carriers; the rest were refused (a handshake that
\* failed, a table that was full, a peer the hub does not admit) and closed.
\*
\* When the edge begins to close, no listener takes another connection: the
\* loop ends on `edge.closing()`.
\*
\* What must never happen:
\*   * more carriers held than the relay's table allows;
\*   * more connections in handshake than the relay allows at once;
\*   * a connection taken after the edge began closing;
\*   * a connection lost: every connection taken is in handshake, a carrier
\*     or refused, and never two of them at once.
\*
\* What must happen: a hub that keeps taking connections still finishes the
\* handshakes it started.
\*
\* Rust owners: crates/database/pinc/src/hub_carrier.rs (`accept_until`, whose
\* select ends on `edge.closing()`, and `HubCarriers::carrier_fns`, whose
\* accept hands pinc one `Accepted` at a time through a queue of
\* ACCEPT_BACKLOG) and crates/database/pinc/src/hub.rs (`spawn_hub`, which
\* installs it as the relay role's carriers with `relay_limits`'s
\* MAX_CARRIERS).
EXTENDS Naturals, FiniteSets, Sequences

\* Carriers: the most carriers the relay holds. Handshaking: the most
\* connections in handshake at once. Listeners: how many accept loops run.
CONSTANT Carriers, Handshaking, Listeners

\* The connections a listener may take: one more than both tables hold
\* together, so a take past a full table is reachable.
MaxTaken == Carriers + Handshaking + 1

\* taken: how many connections were taken. handshaking, carriers, refused:
\* where those connections are now. closing: the edge began to close.
\* at_stop: how many had been taken when it did.
VARIABLES taken, handshaking, carriers, refused, closing, at_stop
vars == <<taken, handshaking, carriers, refused, closing, at_stop>>

\* Nothing has happened yet.
Init == /\ taken = 0 /\ handshaking = 0 /\ carriers = 0 /\ refused = 0
        /\ closing = FALSE /\ at_stop = 0

\* A listener takes the next connection and starts its handshake. A hub whose
\* handshake table is full refuses the connection as it takes it, which is the
\* one case a taken connection never enters a handshake.
Take == /\ ~closing
        /\ taken < MaxTaken
        /\ taken' = taken + 1
        /\ handshaking' = IF handshaking < Handshaking
                          THEN handshaking + 1 ELSE handshaking
        /\ refused' = IF handshaking < Handshaking
                      THEN refused ELSE refused + 1
        /\ UNCHANGED <<carriers, closing, at_stop>>

\* A handshake in progress finishes: the connection becomes a carrier when the
\* carrier table has room, and is refused and closed when it does not.
Finish == /\ handshaking > 0
          /\ handshaking' = handshaking - 1
          /\ carriers' = IF carriers < Carriers
                         THEN carriers + 1 ELSE carriers
          /\ refused' = IF carriers < Carriers
                        THEN refused ELSE refused + 1
          /\ UNCHANGED <<taken, closing, at_stop>>

\* The edge begins to close: every listener stops taking connections, and what
\* had been taken by then is what the hub ever holds.
Stop == /\ ~closing
        /\ closing' = TRUE
        /\ at_stop' = taken
        /\ UNCHANGED <<taken, handshaking, carriers, refused>>

Next == Take \/ Finish \/ Stop

\* Every handshake that started finishes, every listener that could take a
\* connection does while the edge is open, and the edge does close.
Spec == Init /\ [][Next]_vars
     /\ WF_vars(Finish) /\ WF_vars(Take) /\ WF_vars(Stop)

\* Every count is a natural number, and `closing` is a boolean.
TypeOK == /\ taken \in Nat /\ handshaking \in Nat /\ carriers \in Nat
          /\ refused \in Nat /\ at_stop \in Nat /\ closing \in BOOLEAN

\* No more carriers than the relay's table allows.
INV_CarriersBounded == carriers =< Carriers

\* No more connections in handshake than the relay allows at once.
INV_HandshakingBounded == handshaking =< Handshaking

\* Nothing is taken once the edge began to close.
INV_NoAcceptAfterStop == closing => taken = at_stop

\* Every connection taken is in handshake, a carrier, or refused: none is
\* lost between them, and none is counted twice.
INV_Accounted == taken = handshaking + carriers + refused

\* A hub that keeps taking connections never stops finishing handshakes.
LIVE_HandshakesFinish == []<>(handshaking = 0)

\* --- The RED runs: one bug each, planted in the action it lives in. ---

\* The bug: a finished handshake takes a carrier slot without asking the
\* table, so a hub past its carriers keeps accepting more.
TakeRedCarriers == Take
FinishRedCarriers == /\ handshaking > 0
                    /\ handshaking' = handshaking - 1
                    /\ carriers' = carriers + 1
                    /\ UNCHANGED <<taken, refused, closing, at_stop>>
SpecRedCarrierOverflow == Init
     /\ [][TakeRedCarriers \/ FinishRedCarriers \/ Stop]_vars

\* The bug: a listener takes a connection whether the handshake table has room
\* or not.
TakeRedHandshaking == /\ ~closing
                     /\ taken < MaxTaken
                     /\ taken' = taken + 1
                     /\ handshaking' = handshaking + 1
                     /\ UNCHANGED <<carriers, refused, closing, at_stop>>
SpecRedHandshakeOverflow == Init
     /\ [][TakeRedHandshaking \/ Finish \/ Stop]_vars

\* The bug: the accept loop keeps taking connections after the edge began to
\* close. It also lets the handshake table overflow, so the run stops there.
TakeRedClosing ==
    LET room == handshaking < Handshaking IN
    /\ taken < MaxTaken
    /\ taken' = taken + 1
    /\ handshaking' = IF room THEN handshaking + 1 ELSE handshaking
    /\ refused' = IF room THEN refused ELSE refused + 1
    /\ UNCHANGED <<carriers, closing, at_stop>>
SpecRedAcceptAfterStop == Init
     /\ [][TakeRedClosing \/ Finish \/ Stop]_vars

\* The bug: a handshake that finishes is dropped instead of becoming a carrier
\* or being refused.
FinishRedLost == /\ handshaking > 0
                /\ handshaking' = handshaking - 1
                /\ UNCHANGED <<taken, carriers, refused, closing, at_stop>>
SpecRedLostConnection == Init
     /\ [][Take \/ FinishRedLost \/ Stop]_vars
====
