---- MODULE DialPort ----
\* The story, in plain words.
\*
\* Two machines talk over UDP. B dials A and has two local ports: the one it
\* listens on, L, and one spare, S. A flow is one port of B and one peer; a
\* packet B sends to A on a flow the network has lost never arrives, and
\* neither does the answer.
\*
\* A laptop changing Wi-Fi access point can lose every packet of one flow for
\* good or for a time, while another flow between the same machines works. The
\* roam can hit a live link too: the link then dies and must come back.
\*
\* B counts the dials in a row to A that ended with no answer. At two in a row
\* it flips A's port, L to S or S to L, before the next dial, and again at each
\* further two. Only the outcome of a dial resets the count: an answer does,
\* a refusal is an answer, and a datagram that merely arrives from A does not,
\* because A's own dials keep arriving while only B's direction is lost.
\*
\* B also holds a working link to a second peer, C, on the listening port.
\* Flipping the port for A must never move C's link or the port it uses.
\*
\* What must happen: if from some point on one port to A works for good, the
\* link to A comes back. One port, not each at different times: a network that
\* breaks L and S in turn for ever gives no promise.
\*
\* What must never happen: a flip moves another peer's link.
\*
\* A also keeps the addresses it sees. When B dials A, the port B's packet
\* leaves from is what A sees. The port B's signed record names is the one B
\* listens on, L, and that is the one A keeps: a spare port it saw is never
\* kept. The book holds the ports A kept for B; S must never be in it. A third
\* node that A tells about B keeps B's port by the same rule, so its book is
\* this same book.
\*
\* The two RED runs that break liveness, not a safety property:
\*   - NoFlip: B counts the silent dials but never flips its port;
\*   - ListeningOnly: B flips its choice but sends from L always.
\* The RED run that breaks safety:
\*   - KeepsSpare: A books the port it saw on the inbound connection, so B's
\*     spare port joins A's book and the invariant INV_NoSpareInBook fails.
\*
\* Where the model sits in the code:
\*
\*   chosen          PortMap in crates/database/pinc/src/udp_ports.rs, the
\*                   remote address to local socket map RoutedIo::send reads
\*   misses, flips   Node::connection_checked, Node::dial_missed and
\*                   Node::dial_answered in crates/database/pinc/src/endpoint.rs
\*   book            lasting in crates/database/pinc/src/seen_addr.rs, read by
\*                   Node::keep_seen_address in crates/database/pinc/src/serve.rs
\*                   and by share_peers in crates/database/pinc/src/exchange.rs
\*   Dial, answer    Node::connection_checked: Endpoint::connect plus answered,
\*                   and Node::connected writing what arrived in the map
\*   C's link        Node::peers; its socket stays what its map entry names

EXTENDS Naturals

CONSTANTS
    Flips,      \* whether two silent dials in a row flip the dialer's port
    Route,      \* whether a datagram leaves from the port chosen for the peer
    PerPeer,    \* whether a flip changes only the failing peer's port
    KeepSeen    \* whether A keeps the port a packet from B was seen at

VARIABLES
    alive,      \* flows that carry packets now, pairs <<peer, B's port>>
    broken,     \* flows a roam broke for a time, which Restore brings back
    chosen,     \* the port B sends to each peer from now
    misses,     \* silent dials in a row to A so far
    linkA,      \* whether B holds a live link to A
    linkC,      \* whether B holds a live link to C
    book        \* the ports A has kept for B

vars == <<alive, broken, chosen, misses, linkA, linkC, book>>

\* B's two local ports: L listens, S is the spare.
Ports == {"L", "S"}

\* The two peers: A's flow can die, C's never does.
Peers == {"A", "C"}

\* Every variable has the shape it should.
TypeOK ==
    /\ alive \subseteq Peers \X Ports        \* a set of working flows
    /\ broken \subseteq Peers \X Ports       \* a set of flows broken for a time
    /\ alive \cap broken = {}                \* no flow works and is broken at once
    /\ chosen \in [Peers -> Ports]           \* one chosen port per peer
    /\ misses \in 0..1                       \* a streak before the flip resets it
    /\ linkA \in BOOLEAN                     \* the link to A is up or not
    /\ linkC \in BOOLEAN                     \* the link to C is up or not
    /\ book \subseteq Ports                  \* the ports A keeps for B

\* Both links start as the code starts them: A not linked yet, C linked on L.
Init ==
    /\ alive = {<<"A", "L">>, <<"A", "S">>, <<"C", "L">>}   \* every flow works at first
    /\ broken = {}                                          \* nothing broken yet
    /\ chosen = [p \in Peers |-> "L"]                       \* both peers dialed from L
    /\ misses = 0                                           \* no silent dial yet
    /\ linkA = FALSE                                        \* A is not linked
    /\ linkC = TRUE                                         \* C is linked on L
    /\ book = {}                                            \* A has kept nothing yet

\* The port B actually sends to `peer` from: the chosen one, or L when the
\* routing defect is planted.
SendPort(peer) == IF Route THEN chosen[peer] ELSE "L"

\* The other of B's two ports: L and S swap.
Other(port) == IF port = "L" THEN "S" ELSE "L"

\* A dial reaches A when the port its packet leaves from works.
DialReaches == <<"A", SendPort("A")>> \in alive

\* The flow a live link to `peer` uses: the one B sends to it from.
LinkFlow(peer) == <<peer, SendPort(peer)>>

\* A roam kills one flow to A for good, on a live link or a dead one; the
\* link dies when it was using that flow.
KillGood ==
    /\ \E p \in Ports :                             \* the flow that dies
        /\ <<"A", p>> \in alive                     \* it worked until now
        /\ \E q \in Ports : <<"A", q>> \in alive /\ q # p   \* another still works
        /\ alive' = alive \ {<<"A", p>>}            \* it never works again
        /\ broken' = broken \ {<<"A", p>>}          \* it is not waiting a restore
        /\ linkA' = IF LinkFlow("A") = <<"A", p>>   \* if the link used it
                    THEN FALSE                      \* the link dies with it
                    ELSE linkA                      \* else the link stays up
    /\ UNCHANGED <<chosen, misses, linkC, book>>    \* no port, count or book entry changes

\* A roam breaks one flow to A for a time; a Restore later brings it back.
\* The link dies when it was using the broken flow.
Break ==
    /\ \E p \in Ports :                             \* the flow that breaks
        /\ <<"A", p>> \in alive                     \* it worked until now
        /\ \E q \in Ports : <<"A", q>> \in alive /\ q # p   \* another still works
        /\ alive' = alive \ {<<"A", p>>}            \* it stops working
        /\ broken' = broken \cup {<<"A", p>>}       \* it waits for a restore
        /\ linkA' = IF LinkFlow("A") = <<"A", p>>   \* if the link used it
                    THEN FALSE                      \* the link dies with it
                    ELSE linkA                      \* else the link stays up
    /\ UNCHANGED <<chosen, misses, linkC, book>>    \* no port, count or book entry changes

\* The network recovers one flow that was broken for a time.
Restore ==
    /\ broken # {}                                  \* some flow is waiting
    /\ \E f \in broken :                            \* pick one of them
        /\ alive' = alive \cup {f}                  \* it works again
        /\ broken' = broken \ {f}                   \* it stops waiting
    /\ UNCHANGED <<chosen, misses, linkA, linkC, book>>   \* nothing else moves

\* B dials A from the port chosen for A. A reachable dial brings the link up
\* and resets the count. A silent one raises the count; at the second, when
\* flips are on, the port for A changes before the next dial.
Dial ==
    /\ ~linkA                                       \* only dial while A is down
    /\ IF DialReaches                               \* the dial reaches A
       THEN /\ linkA' = TRUE                        \* the link is up
            /\ misses' = 0                          \* the answer resets the count
            /\ chosen' = chosen                     \* an answer flips nothing
       ELSE /\ linkA' = FALSE                       \* no answer: the dial misses
            /\ IF misses = 1                        \* the second silent dial in a row
               THEN /\ misses' = 0                  \* the streak flips and restarts
                    /\ chosen' = IF Flips           \* when flips are on
                                 THEN IF PerPeer    \* only the failing peer moves
                                      THEN [chosen EXCEPT !["A"] = Other(chosen["A"])]
                                      ELSE [p \in Peers |-> Other(chosen[p])]
                                 ELSE chosen        \* no flip: the port stays
               ELSE /\ misses' = misses + 1         \* one more silent dial
                    /\ chosen' = chosen             \* the port stays for now
    /\ UNCHANGED <<alive, broken, linkC, book>>     \* no flow, other link or book entry changes

\* A keeps the port a packet from B was seen at, or the port B's record names.
Seen ==
    /\ DialReaches                                   \* a packet from B reached A
    /\ book' = book \cup {IF KeepSeen THEN SendPort("A") ELSE "L"}
    /\ UNCHANGED <<alive, broken, chosen, misses, linkA, linkC>>

Next == KillGood \/ Break \/ Restore \/ Dial \/ Seen

Spec == Init /\ [][Next]_vars
        /\ WF_vars(Dial)                            \* a dial that stays possible happens
        /\ WF_vars(Restore)                         \* a restore that stays possible happens

\* One port to A works from some point on for ever.
EventuallyGood == \E p \in Ports : <>[](<<"A", p>> \in alive)

\* Whenever one port to A works for good, the link to A comes back.
Liveness == [] (EventuallyGood => <>linkA)

\* C's link stays up on the listening flow it was opened on.
INV_OtherPeer == linkC /\ chosen["C"] = "L"

\* No flow is both working and broken.
INV_FlowParts == alive \cap broken = {}

\* A never books a spare port of B: only the port B listens on.
INV_NoSpareInBook == "S" \notin book

\* The count stays in the range TypeOK names.
StateBound == misses \in 0..1

====
