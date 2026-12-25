---- MODULE P2pRpcStreamCaps ----
\* The story. Each request to the node's API over P2P is one stream, served by
\* one task. Some streams last milliseconds (a query), others hours (a
\* subscription, a backup). Peers are strangers, so the node bounds how many it
\* serves: per peer, so one peer cannot take everything, and in all, so many
\* peers cannot either. Short and long streams are two protocols with their own
\* bounds: a peer full of subscriptions can still ask a question. A client-signing
\* session, which stays open while its caller signs, is a kind of long stream with
\* bounds of its own, and the model's long kind stands for it as for the others.
\* A stream takes a place in its peer's count first and then one in the total; if
\* the total is full, it gives the first one back. A signing session takes both in
\* one step, which is a case of the two steps here, and never waits for a place.
\*
\* What must never happen: a peer or all peers together hold more streams of a
\* kind than allowed; a place stays taken after its stream ended; long streams
\* keep a peer from making a short call.
\*
\* It models
\*   crates/database/pinc/src/stream_protocols.rs Registered::acquire_stream (the
\*     peer's place, then the total's) and StreamPlace (given back when dropped),
\*     with DefraProtocol's bounds. The long streams' own are specified before
\*     their code (#3705);
\*   crates/surfaces/p2p-adapter/src/rpc/stream/sign_slots.rs SigningSlots::take
\*     (a long kind's places, in one step) and SigningSlot (given back when
\*     dropped, whatever ends the session), with its own bounds: four per peer and
\*     32 in all;
\*   crates/database/pinc/src/serve.rs Node::serve_stream (Ask, Answer: a stream past a
\*     bound is reset with RESET_BUSY before its handler runs).
EXTENDS Naturals

CONSTANTS
  PeerCap,  \* the most streams of one kind a peer may hold
  TotalCap, \* the most streams of one kind all peers may hold
  Bug       \* "None" for the design; otherwise the one guard a RED config breaks

\* Each RED value plants one bug:
\*   NoPeerCap  nothing bounds one peer
\*   NoTotal    nothing bounds all peers together
\*   KeepFirst  a stream refused by the total keeps its place in its peer's count
\*   Leak       a stream that is cut keeps its place
\*   OneTag     short and long streams share one bound per peer
\*   OneTotal   short and long streams share one bound over all peers
ASSUME Bug \in {"None", "NoPeerCap", "NoTotal", "KeepFirst", "Leak", "OneTag", "OneTotal"}

Kinds == {"call", "long"}        \* a short call, or a long-lived stream
Peers == {"p1", "p2", "p3"}      \* three peers, enough to pass a total of three

VARIABLES
  open,   \* how many streams of each kind each peer has open
  asking, \* how many streams have a place in their peer's count and not yet in the total
  places, \* each peer's count of each kind
  total   \* the count of each kind over all peers

\* All of them, for steps that change nothing.
vars == <<open, asking, places, total>>

\* No peer has a stream of any kind.
None == [k \in Kinds |-> [p \in Peers |-> 0]]

\* No stream, no place taken.
Init ==
  /\ open = None /\ asking = None                     \* nothing open or asking
  /\ places = None                                    \* nothing counted per peer
  /\ total = [k \in Kinds |-> 0]                      \* nor in all

\* The places counted against peer p for a stream of kind k (RED OneTag: of both kinds).
Counted(k, p) == IF Bug = "OneTag" THEN places["call"][p] + places["long"][p] ELSE places[k][p]

\* The places counted against all peers for a kind (RED OneTotal: of both kinds).
CountedAll(k) == IF Bug = "OneTotal" THEN total["call"] + total["long"] ELSE total[k]

\* A stream arrives and takes a place in its peer's count, in one step. Without
\* room it is reset at once, which changes nothing here.
Ask(k, p) ==
  /\ (Counted(k, p) < PeerCap \/ Bug = "NoPeerCap")   \* room (RED: not asked)
  /\ places[k][p] <= PeerCap                          \* the count stays small for TLC
  /\ places' = [places EXCEPT ![k][p] = @ + 1]        \* counted for the peer
  /\ asking' = [asking EXCEPT ![k][p] = @ + 1]        \* now for the total
  /\ UNCHANGED <<open, total>>

\* It takes a place in the total and opens, or finds it full, is reset, and
\* gives its first place back.
Answer(k, p) ==
  /\ asking[k][p] > 0                                 \* one is asking
  /\ asking' = [asking EXCEPT ![k][p] = @ - 1]        \* it gets its answer
  /\ IF CountedAll(k) < TotalCap \/ Bug = "NoTotal"   \* room in all (RED: not asked)
       THEN /\ open' = [open EXCEPT ![k][p] = @ + 1]  \* open
            /\ total' = [total EXCEPT ![k] = @ + 1]   \* and counted
            /\ UNCHANGED places
       ELSE /\ places' = IF Bug = "KeepFirst" THEN places  \* RED: not given back
                         ELSE [places EXCEPT ![k][p] = @ - 1]
            /\ UNCHANGED <<open, total>>

\* A stream ends well: both places are free.
Finish(k, p) ==
  /\ open[k][p] > 0                                   \* there is one
  /\ open' = [open EXCEPT ![k][p] = @ - 1]            \* it ends
  /\ places' = [places EXCEPT ![k][p] = @ - 1]        \* free for its peer
  /\ total' = [total EXCEPT ![k] = @ - 1]             \* and for all
  /\ UNCHANGED asking

\* A stream is cut (deadline, reset, lost connection): its places are free too.
Cut(k, p) ==
  /\ open[k][p] > 0                                   \* there is one
  /\ open' = [open EXCEPT ![k][p] = @ - 1]            \* it ends
  /\ IF Bug = "Leak" THEN UNCHANGED <<places, total>> \* RED: they stay taken
     ELSE /\ places' = [places EXCEPT ![k][p] = @ - 1]  \* free for its peer
          /\ total' = [total EXCEPT ![k] = @ - 1]       \* and for all
  /\ UNCHANGED asking

\* Any one step.
Next == \E k \in Kinds, p \in Peers : Ask(k, p) \/ Answer(k, p) \/ Finish(k, p) \/ Cut(k, p)
\* Safety only.
Spec == Init /\ [][Next]_vars

\* The streams of kind k open in all.
OpenAll(k) == open[k]["p1"] + open[k]["p2"] + open[k]["p3"]

\* Every variable holds a value of its kind.
INV_TypeOK ==
  /\ {open, asking, places} \subseteq [Kinds -> [Peers -> Nat]]  \* a count per kind and peer
  /\ total \in [Kinds -> Nat]                        \* a count per kind

\* No peer holds more streams of a kind than its bound.
INV_PeerCap == \A k \in Kinds, p \in Peers : open[k][p] <= PeerCap

\* All peers together stay within the bound of each kind.
INV_TotalCap == \A k \in Kinds : OpenAll(k) <= TotalCap

\* The counts say exactly what is open or asking: no place is lost.
INV_PlacesExact == \A k \in Kinds :
  /\ total[k] = OpenAll(k)                                          \* in all
  /\ \A p \in Peers : places[k][p] = open[k][p] + asking[k][p]      \* and per peer

\* Long streams never keep a call out: a peer with fewer calls than its bound can
\* always ask for one, and while all peers together have fewer calls than theirs,
\* one that asked opens. This counts the calls that are really there.
INV_LongNeverBlocksCalls ==
  /\ \A p \in Peers : open["call"][p] + asking["call"][p] < PeerCap => ENABLED Ask("call", p)  \* past its peer's count
  /\ \A p \in Peers : (asking["call"][p] > 0 /\ OpenAll("call") < TotalCap)                    \* and past the total
       => ENABLED (Answer("call", p) /\ open'["call"][p] = open["call"][p] + 1)
====
