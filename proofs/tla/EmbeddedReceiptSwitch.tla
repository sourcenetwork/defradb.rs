---- MODULE EmbeddedReceiptSwitch ----
\* The story, in plain words.
\*
\* A node hosts a Vera node in its own process. The document ACP provider
\* reaches it through a link (crates/engine/vera-embedded/src/link.rs Link):
\* the provider sends a signed request through the link and then asks,
\* again and again, for the request's receipt until one comes
\* (until_receipt in crates/engine/vera/src/vera_rs/receipt_wait.rs).
\*
\* A switch of the account's active device (HostedNode::follow or
\* take_over, crates/engine/vera-embedded/src/host/switch.rs) first holds
\* the old node's blocks, so a request it took and had not finalized never
\* will be. Then it stops the old node: for a moment no node is behind the
\* link, and an ask then is answered "stopped". Then it starts a new node
\* in the old one's place behind the same link. The new node never took the
\* request: as a backup it takes none, and the active device it follows was
\* never sent this one. It answers every ask with "no receipt yet".
\*
\* So a wait whose asks all fall outside that moment would ask the new node
\* for ever (in the code: until a 30 second deadline, which outlasts the
\* create that waits for the registration). The transport therefore keeps,
\* for each request it sent, the node that took it (crates/engine/
\* vera-embedded/src/sent.rs Sent::record, submission.rs EmbeddedTransport
\* call). An ask answered "no receipt yet" for a request whose node has
\* stopped is answered "stopped", as that node would have answered it
\* (submission.rs receipt, Sent::taken_by_stopped). The provider keeps the
\* request owed for the next active node.
\*
\* Who acts: the wait (it sends once, then asks), the old node (it may
\* finalize the request while no switch holds it), and the switch (it may
\* begin at any time; then it holds, stops and replaces the old node).
\*
\* What must never happen:
\*   1. the wait is told "stopped" while a receipt is there to read: a
\*      request that was finalized is then owed again for nothing
\*      - INV_NoFalseStop;
\*   2. the wait never ends - LIVE_Ends.
\*
\* The Rust code each guard models:
\*   Records    submission.rs EmbeddedTransport::call: a send that the node
\*              took records the node behind the link (Sent::record), and an
\*              ask answered "no receipt yet" consults that record
\*              (receipt, Sent::taken_by_stopped);
\*   NullOnly   submission.rs receipt: "stopped" replaces only a "no receipt
\*              yet" answer; a receipt the node behind the link holds is
\*              returned, and the record lets go of the request.
\*
\* Not modeled here: the timing of the asks (ReceiptWait.tla), a send that
\* fails and is sent again (PendingSubmission.tla), the switch's own steps
\* and the host's stop (EmbeddedVeraSwitch.tla, EmbeddedVeraStop.tla). The
\* host's stop closes the link and clears the record; every ask after it is
\* answered "stopped" by the empty link, which is the moment modeled here.

EXTENDS Naturals  \* plain values only; nothing is counted

CONSTANTS
  Records,   \* TRUE: the transport keeps the node each request went to
  NullOnly   \* TRUE: "stopped" replaces only a "no receipt yet" answer

VARIABLES
  phase,     \* the wait: "send", "ask", "receipt" (done) or "stopped" (done)
  link,      \* behind the link: "old", "none" (the moment between) or "new"
  took,      \* TRUE once the old node took the request
  noted,     \* TRUE once the transport's record names the old node for it
  switching, \* TRUE once a switch began: the old node finalizes nothing more
  landed,    \* TRUE once the old node finalized the request: its receipt is there
  why        \* what answered "stopped": "none" yet, "link" (no node behind it) or "record"

vars == <<phase, link, took, noted, switching, landed, why>>  \* every variable

TypeOK ==
  /\ phase \in {"send", "ask", "receipt", "stopped"}  \* a known step of the wait
  /\ link \in {"old", "none", "new"}                  \* a known state of the link
  /\ took \in BOOLEAN                                 \* a flag
  /\ noted \in BOOLEAN                                \* a flag
  /\ switching \in BOOLEAN                            \* a flag
  /\ landed \in BOOLEAN                               \* a flag
  /\ why \in {"none", "link", "record"}                \* a known cause

Init ==
  /\ phase = "send"        \* the request is signed and not sent yet
  /\ link = "old"          \* the old node is behind the link
  /\ took = FALSE          \* nobody took the request
  /\ noted = FALSE         \* and the record names no node for it
  /\ switching = FALSE     \* no switch began
  /\ landed = FALSE        \* and the request is in no block
  /\ why = "none"          \* and nothing answered "stopped"

\* The old node has stopped: the switch took it from behind the link.
OldStopped == link # "old"

\* A receipt is there to read from whichever node is behind the link: the
\* new node holds the chain the old one finalized.
Served == landed /\ link # "none"

\* ---- The wait ----

\* The wait sends the request through the link. With the old node behind it
\* the node takes the request (and with Records the transport notes that
\* node); with no node behind it the send is refused and the wait ends; the
\* new node is a backup and refuses it the same way.
Send ==
  /\ phase = "send"                                         \* not sent yet
  /\ IF link = "old"
       THEN /\ took' = TRUE                     \* the node took it
            /\ noted' = Records                 \* the record names it
            /\ phase' = "ask"                   \* asks come next
       ELSE /\ phase' = "stopped"               \* refused: owed
            /\ UNCHANGED <<took, noted>>        \* nobody took it
  /\ UNCHANGED <<link, switching, landed, why>>

\* The wait asks and the node behind the link holds the receipt: done.
Found ==
  /\ phase = "ask"                                 \* the wait asks
  /\ Served                                        \* and the receipt is there
  /\ IF ~NullOnly /\ noted /\ OldStopped          \* without NullOnly the record wins
       THEN /\ phase' = "stopped"                 \* and hides the receipt
            /\ why' = "record"                    \* the record said so
       ELSE /\ phase' = "receipt"                 \* the receipt is read
            /\ UNCHANGED why                      \* nothing said "stopped"
  /\ UNCHANGED <<link, took, noted, switching, landed>>

\* The wait asks while no node is behind the link: the link answers
\* "stopped", and the wait ends.
Gap ==
  /\ phase = "ask"          \* the wait asks
  /\ link = "none"          \* in the moment between the two nodes
  /\ phase' = "stopped"     \* "stopped": the request stays owed
  /\ why' = "link"         \* the empty link said so
  /\ UNCHANGED <<link, took, noted, switching, landed>>

\* The wait asks and the node behind the link has no receipt. With the
\* record, a request whose node stopped is answered "stopped"; otherwise the
\* wait asks again later.
Missing ==
  /\ phase = "ask"                                          \* the wait asks
  /\ link # "none"                                          \* a node answers
  /\ ~Served                                                \* "no receipt yet"
  /\ IF noted /\ OldStopped                    \* its node stopped
       THEN /\ phase' = "stopped"              \* answered as it would
            /\ why' = "record"                 \* the record said so
       ELSE UNCHANGED <<phase, why>>            \* ask again later
  /\ UNCHANGED <<link, took, noted, switching, landed>>

\* ---- The old node ----

\* The old node finalizes the request, unless a switch holds its blocks.
Land ==
  /\ took                   \* it took the request
  /\ ~landed                \* not finalized yet
  /\ ~switching             \* and no switch holds it
  /\ link = "old"           \* it still runs
  /\ landed' = TRUE         \* now its receipt is there
  /\ UNCHANGED <<phase, link, took, noted, switching, why>>

\* ---- The switch ----

\* A switch begins: the old node's blocks are held from now on. Nothing
\* promises that one ever begins.
Hold ==
  /\ ~switching            \* no switch yet
  /\ switching' = TRUE     \* now one holds the old node
  /\ UNCHANGED <<phase, link, took, noted, landed, why>>

\* The switch stops the old node: no node is behind the link for a moment.
Stop ==
  /\ switching             \* a switch began
  /\ link = "old"          \* and the old node still runs
  /\ link' = "none"        \* now it stopped
  /\ UNCHANGED <<phase, took, noted, switching, landed, why>>

\* The switch starts the new node behind the same link.
Open ==
  /\ link = "none"         \* the old node stopped
  /\ link' = "new"         \* the new node serves now
  /\ UNCHANGED <<phase, took, noted, switching, landed, why>>

\* Any one thing happens.
Next ==
  \/ Send \/ Found \/ Gap \/ Missing   \* the wait
  \/ Land                              \* the old node
  \/ Hold \/ Stop \/ Open              \* the switch

\* Fairness: the wait asks, the old node finalizes what it may, and a switch
\* that began finishes. Asking in the moment between the nodes is promised
\* nothing: Gap has no fairness, so a run may always ask outside it.
Spec ==
  /\ Init                                               \* start before the send
  /\ [][Next]_vars                                      \* then take steps
  /\ WF_vars(Send) /\ WF_vars(Found) /\ WF_vars(Missing)  \* the wait moves
  /\ WF_vars(Land)                                      \* the old node finalizes
  /\ WF_vars(Stop) /\ WF_vars(Open)                     \* a switch finishes

\* ---- What must hold ----

\* The record never answers "stopped" for a request the old node finalized:
\* that receipt is there to read from the new node. (An ask in the moment
\* between the nodes is answered "stopped" by the empty link whatever was
\* finalized; the provider keeps that request and asks for it again when it
\* next sends, PendingSubmission.tla.)
INV_NoFalseStop == why = "record" => ~landed

\* The wait ends: with the receipt, or with "stopped" and the request owed.
LIVE_Ends == <>(phase \in {"receipt", "stopped"})

====
