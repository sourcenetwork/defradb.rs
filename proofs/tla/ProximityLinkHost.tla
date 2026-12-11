---- MODULE ProximityLinkHost ----
\* The story, in plain words.
\*
\* A phone's radio (the host) opens byte channels to nearby phones and tells
\* a DefraDB node about each one. The radio gives every channel a name of its
\* own, a handle, and the node uses that handle whenever it wants the radio to
\* send on the channel. Two threads run at once: the radio's, which opens and
\* closes channels and reports them, and the node's endpoint, which hears of
\* each report from a queue and then sends on the link.
\*
\* Because the endpoint may send the moment the report is queued, before the
\* radio's call has even returned, the radio must be ready for bytes on a
\* handle before it reports it: it registers the channel under the handle
\* first. And because the endpoint learns of a close only later, it may still
\* send on a handle the radio has just closed: the radio drops those bytes,
\* which is safe only if the handle never comes back naming a new channel.
\* Last, a radio may be wrong and report a handle that already names an open
\* link; the node refuses that report, so the open link goes on.
\*
\* What must never happen:
\*   1. the node sends on a handle and the bytes reach no channel the radio
\*      holds for it, or another channel than the one the node meant
\*      - INV_SendsLand;
\*   2. a link the node took is replaced by a second report naming its
\*      handle - INV_KeepsOpenLink.
\*
\* Rust code modelled (crates/database/pinc/src/local_link/):
\*   | Action      | Code                                                      |
\*   |-------------|-----------------------------------------------------------|
\*   | Up          | the radio opens a channel and registers it under a handle |
\*   |             | (local_link/memory.rs MemoryHost::open; BleRadio in the Java SDK)    |
\*   | Report      | local_link/host.rs LocalLinks::opened and LocalLinks::accepted:      |
\*   |             | LocalLinks::admit, the live check and the Opened event   |
\*   | Dup         | a radio reporting a handle it already reported open       |
\*   | Drop        | the radio closes a channel: LocalLinks::closed            |
\*   | TakeOpened  | local_link/bridge.rs Node::link_opened, skipping a link   |
\*   |             | no longer live (Shared::is_live)                          |
\*   | Send        | local_link/bridge.rs LinkBridge::send and local_link/io.rs LinkIo::send         |
\*   | TakeClosed  | local_link/bridge.rs Node::link_closed                               |
\*
\* Guards, each turned off by one RED configuration:
\*   | RegisterFirst | the radio registers a channel before it reports it      |
\*   | DupGuard      | LocalLinks::admit refuses a handle that is already live |
\*   | NoReuse       | the radio never names a second channel with a handle    |
\*   | LiveCheck     | the endpoint skips an Opened whose link the radio has   |
\*   |               | closed since, so its table never holds a closed link    |
EXTENDS Naturals, Sequences

CONSTANTS Handles, C, RegisterFirst, DupGuard, NoReuse, LiveCheck

ASSUME
  \* The handles are a set, there is at least one channel, and every guard
  \* is on or off.
  /\ C \in Nat \ {0}
  /\ \A g \in {RegisterFirst, DupGuard, NoReuse, LiveCheck} : g \in BOOLEAN

\* The channels the radio may open over the run, numbered in order.
Chans == 1..C

VARIABLES
  stage,     \* stage[c]: "idle" (not opened), "up" (open, not reported),
             \* "named" (reported and taken), "closed"
  hand,      \* hand[c]: the handle the radio gave channel c, 0 for none yet
  reg,       \* reg[c]: the radio has registered c under its handle
  rmap,      \* rmap[h]: the channel the radio sends handle h's bytes to, 0 none
  used,      \* the handles the radio has given out
  live,      \* live[h]: the channel the node's live map took for h, 0 none
  events,    \* the Opened events waiting for the endpoint: <<h, c>> pairs
  closes,    \* the closes waiting for the endpoint: <<h, c>> pairs
  known,     \* known[h]: the channel the endpoint's table holds for h, 0 none
  misroute   \* some send reached no channel, or the wrong one

vars == <<stage, hand, reg, rmap, used, live, events, closes, known, misroute>>

\* The value "no channel".
None == 0

TypeOK ==
  \* Each variable stays in its range.
  /\ stage \in [Chans -> {"idle", "up", "named", "closed"}]
  /\ hand \in [Chans -> Handles \cup {0}]
  /\ reg \in [Chans -> BOOLEAN]
  /\ rmap \in [Handles -> 0..C]
  /\ used \subseteq Handles
  /\ live \in [Handles -> 0..C]
  /\ known \in [Handles -> 0..C]
  /\ misroute \in BOOLEAN

Init ==
  \* No channel is open, nothing is registered, reported or known.
  /\ stage = [c \in Chans |-> "idle"]
  /\ hand = [c \in Chans |-> 0]
  /\ reg = [c \in Chans |-> FALSE]
  /\ rmap = [h \in Handles |-> None]
  /\ used = {}
  /\ live = [h \in Handles |-> None]
  /\ events = <<>>
  /\ closes = <<>>
  /\ known = [h \in Handles |-> None]
  /\ misroute = FALSE

\* The next channel the radio opens: the lowest one never opened.
NextChan(c) ==
  \* c is idle and every channel below it was opened already.
  /\ stage[c] = "idle"
  /\ \A b \in Chans : b < c => stage[b] # "idle"

Up(c, h) ==
  \* The radio opens channel c and names it h. A careful radio takes a handle
  \* it never used; a careless one (NoReuse off) takes any handle it does not
  \* hold a channel under now. With RegisterFirst it registers c under h at
  \* once, so bytes for h reach c from now on.
  /\ NextChan(c)
  /\ IF NoReuse THEN h \notin used ELSE rmap[h] = None
  /\ stage' = [stage EXCEPT ![c] = "up"]
  /\ hand' = [hand EXCEPT ![c] = h]
  /\ used' = used \cup {h}
  /\ reg' = [reg EXCEPT ![c] = RegisterFirst]
  /\ rmap' = IF RegisterFirst THEN [rmap EXCEPT ![h] = c] ELSE rmap
  /\ UNCHANGED <<live, events, closes, known, misroute>>

Dup(c, h) ==
  \* A wrong radio opens channel c and reports it under h, a handle the node
  \* holds a live link under now. It registers nothing: its own map already
  \* sends h's bytes to the first channel. With DupGuard the node refuses
  \* the report and the radio closes c; without it, the node takes c in
  \* place of the open link.
  /\ NextChan(c)
  /\ live[h] # None
  /\ hand' = [hand EXCEPT ![c] = h]
  /\ IF DupGuard
       THEN /\ stage' = [stage EXCEPT ![c] = "closed"]
            /\ UNCHANGED <<live, events>>
       ELSE /\ stage' = [stage EXCEPT ![c] = "named"]
            /\ live' = [live EXCEPT ![h] = c]
            /\ events' = Append(events, <<h, c>>)
  /\ UNCHANGED <<reg, rmap, used, closes, known, misroute>>

Report(c) ==
  \* The radio reports channel c under its handle h, in one call to the
  \* node's live map, which takes c and queues an Opened event: the endpoint
  \* may act on it before the radio's call returns. (A careful radio's
  \* handle is never live already: see Dup for one that is.)
  LET h == hand[c] IN
  /\ stage[c] = "up"
  /\ live[h] = None
  /\ stage' = [stage EXCEPT ![c] = "named"]
  /\ live' = [live EXCEPT ![h] = c]
  /\ events' = Append(events, <<h, c>>)
  /\ UNCHANGED <<hand, reg, rmap, used, closes, known, misroute>>

RegisterLate(c) ==
  \* RED RegisterFirst only: the radio registers c only after reporting it.
  /\ stage[c] = "named" /\ ~reg[c]
  /\ reg' = [reg EXCEPT ![c] = TRUE]
  /\ rmap' = [rmap EXCEPT ![hand[c]] = c]
  /\ UNCHANGED <<stage, hand, used, live, events, closes, known, misroute>>

Drop(c) ==
  \* The radio closes a registered, reported channel c: it forgets it,
  \* clears the node's live entry, and queues the close for the endpoint.
  LET h == hand[c] IN
  /\ stage[c] = "named" /\ reg[c]
  /\ stage' = [stage EXCEPT ![c] = "closed"]
  /\ rmap' = [rmap EXCEPT ![h] = IF @ = c THEN None ELSE @]
  /\ live' = [live EXCEPT ![h] = IF @ = c THEN None ELSE @]
  /\ closes' = Append(closes, <<h, c>>)
  /\ UNCHANGED <<hand, reg, used, events, known, misroute>>

TakeOpened ==
  \* The endpoint takes the next Opened event into its table. With LiveCheck
  \* it skips the event when the live map no longer holds that channel under
  \* the handle: the radio closed it, and its close is queued or handled.
  LET h == Head(events)[1]
      c == Head(events)[2]
  IN
  /\ events # <<>>
  /\ known' = IF LiveCheck /\ live[h] # c THEN known ELSE [known EXCEPT ![h] = c]
  /\ events' = Tail(events)
  /\ UNCHANGED <<stage, hand, reg, rmap, used, live, closes, misroute>>

Send(h) ==
  \* The endpoint sends on handle h, meaning the channel its table holds.
  \* The bytes land if the radio sends h's bytes to that channel; the radio
  \* drops them if it has closed that channel and holds nothing under h.
  \* Anything else is a misroute: bytes for a channel the radio has not
  \* registered yet, or for a newer channel under a reused handle.
  LET c == known[h] IN
  /\ c # None
  /\ misroute' = (misroute \/ ~(rmap[h] = c \/ (rmap[h] = None /\ stage[c] = "closed")))
  /\ UNCHANGED <<stage, hand, reg, rmap, used, live, events, closes, known>>

TakeClosed ==
  \* The endpoint takes the next close and forgets the handle's link.
  /\ closes # <<>>
  /\ known' = [known EXCEPT ![Head(closes)[1]] = None]
  /\ closes' = Tail(closes)
  /\ UNCHANGED <<stage, hand, reg, rmap, used, live, events, misroute>>

Next ==
  \* One step of the radio or of the endpoint.
  \/ \E c \in Chans, h \in Handles : Up(c, h) \/ Dup(c, h)
  \/ \E c \in Chans : Report(c) \/ RegisterLate(c) \/ Drop(c)
  \/ TakeOpened \/ TakeClosed
  \/ \E h \in Handles : Send(h)

Spec ==
  \* Any interleaving of the two threads.
  Init /\ [][Next]_vars

INV_SendsLand ==
  \* Every send reaches the channel the node meant, or is dropped because
  \* that channel is closed.
  ~misroute

INV_NoStaleLink ==
  \* Once the endpoint has taken every event and close, its table holds no
  \* channel the radio has closed.
  (events = <<>> /\ closes = <<>>) =>
    \A h \in Handles : known[h] # None => stage[known[h]] # "closed"

INV_KeepsOpenLink ==
  \* A link the node took stays the one its handle names until it closes.
  \A c \in Chans : stage[c] = "named" => live[hand[c]] = c
====
