---- MODULE ProximityLinkTable ----
\* The story, in plain words.
\*
\* A phone runs a DefraDB node. The phone's radio code (the host) finds other
\* phones nearby and tells the node: "device d is in range, and it says it is
\* node p". The node decides whether to ask the host for a link to d. A link
\* is a byte channel to one device; the host opens it, and then pinc runs its
\* handshake over it, which proves which node is really on the other end.
\* Links also arrive the other way: a nearby phone opens one to us.
\*
\* The node keeps a table of its links. Some rules keep that table sane:
\*   * it never asks for a link to a node it would refuse anyway (not on
\*     the allowlist, revoked, or hung up on);
\*   * it never holds more than Max links at once;
\*   * it never asks for a second link to a node it already has one to;
\*   * a device that said it was one node and proved to be another is shut,
\*     and not asked for again until the host reports it gone and back,
\*     whatever node it says it is in the meantime;
\*   * when two phones open links to each other at the same moment, both
\*     keep the link the lower node ID opened and shut the other;
\*   * each link has its own internal address, made of a slot and a
\*     generation, so a packet pinc sent to an old link is never handed to a
\*     newer link that took over the same slot;
\*   * the first link proven to a node gives that node a home address,
\*     which pinc is told of and keeps sending to; every later working link
\*     to the node takes the home address, so pinc's connection goes on
\*     over whichever link carries it now;
\*   * a discovery that had to wait for room is opened once a link closes.
\*
\* A tiny example. The node has room for one link. It finds phones A and B
\* and opens a link to A; B waits. A's link drops. The node looks at what is
\* waiting again, and opens a link to B.
\*
\* What must never happen:
\*   1. more than Max links at once - INV_Cap;
\*   2. a link asked for to a node the node would refuse - INV_AdmittedOnly;
\*   3. two links asked for to the same node - INV_OneOutboundPerPeer;
\*   4. two working links to the same node after the handshake
\*      - INV_OneReadyPerPeer;
\*   5. a device that lied about its node kept or asked for again before
\*      it is reported gone - INV_NoLiar, INV_ShutUntilLost;
\*   6. a packet meant for one link handed to another - INV_NoMisdelivery;
\*   6b. a working link to a node at another address than the one pinc
\*      sends that node's packets to - INV_PathKept;
\*   7. a waiting discovery left waiting forever while there is room
\*      - LIVE_CandidateOpens.
\*
\* Correspondence with the Rust code (crates/database/pinc/src/local_link/):
\*
\*   | Model              | Rust                                                     |
\*   |--------------------|----------------------------------------------------------|
\*   | Discover, Lose     | LinkTable::discovered, LinkTable::lost (local_link/table.rs),       |
\*   |                    | fed each device's latest report by Shared::sightings     |
\*   |                    | (local_link/host.rs, ProximityLinkReports.tla)            |
\*   | Readvertise        | LinkTable::discovered for a device already in range      |
\*   | adv                | Device::hint, what each device advertises now            |
\*   | lk[l].hint         | Entry::hint (the request's until opened): the node a     |
\*   |                    | link was asked for, kept after a Lose or Readvertise     |
\*   | KeepShutGuard      | discovered leaves Device::blocked as it is               |
\*   | Open, Pump         | LinkTable::pump: the open requests it returns            |
\*   | wake               | LinkTable::dirty, set by discovered and by every close   |
\*   | Admit              | the admission check pump calls (Allowlist, DisconnectGate)|
\*   | HostOpened         | LinkTable::opened with Opening::Asked: the host's report |
\*   |                    | of the link it was asked for, under its own handle       |
\*   |                    | (ProximityLinkHost.tla)                                   |
\*   | Inbound            | LinkTable::opened with Opening::Accepted                 |
\*   | Prove              | LinkTable::proved, called by the bridge (local_link/bridge.rs) when |
\*   |                    | the link's handshake (ProximityLinkHandshake.tla) proves |
\*   |                    | a peer; a lie is caught earlier, at the hello, by        |
\*   |                    | LinkTable::claimed, with the same outcome                |
\*   | home               | LinkTable::homes, kept by LinkTable::go_home             |
\*   | RadioDrop, HostFail| LinkTable::closed                                        |
\*   | Fresh(l), lk[l].a  | LinkAddr in local_link/addr.rs: relay_addr(LOCAL_RELAY, slot), with |
\*   |                    | the generation in the port                               |
\*   | Send, Route        | pinc's packets to the address it was told of             |
\*   |                    | (Endpoint::add_address in local_link/bridge.rs), RoutedIo::send and |
\*   |                    | LinkTable::route (local_link/io.rs, local_link/table.rs)                       |
\*   | CapGuard           | pump and opened count live links against max_links      |
\*   | AdmitGuard         | pump asks only for admitted hints                        |
\*   | DedupGuard         | pump skips a hint or device that has a live link         |
\*   | TieBreakGuard      | proved keeps the link the lower node ID opened           |
\*   | MismatchGuard      | claimed (at the hello) and proved shut a link whose node |
\*   |                    | differs from the one it was asked for (Entry::hint, kept |
\*   |                    | after a Lose), and block its device while it is known    |
\*   | GenGuard           | each link's address carries a fresh generation           |
\*   | HomeGuard          | go_home gives a ready link its peer's home address       |
\*   | RecheckGuard       | closed sets dirty, so pump looks again                   |
\*
\* Gaps, explained:
\*   * One node is modeled, with the world around it free. That both phones
\*     keep the same link of a pair is a property of the rule alone (it
\*     depends only on the two openers' IDs), proved in Lean
\*     (keep_agrees in proofs/lean/ProximityLink.lean).
\*   * Admission is fixed for the run. A revocation while a link is up is
\*     pinc's admission, which closes the connection; the link then closes
\*     like any other.
\*   * Link records are numbered 1..L and never reused, so a run opens at
\*     most L links in all; slots are what the code reuses, and with
\*     GenGuard off every link shares slot 0, generation 0, the worst case.
\*   * Homes are never given up here. The code keeps at most HOMES of them
\*     and gives up the oldest one no link holds; its slot comes back under
\*     a new generation, which is GenGuard's case.
\*   * Only device 3 changes what it says while in range (Readvertisers),
\*     which keeps the GREEN run under its time budget.
\*   * Bytes, framing and backpressure are not here: the framing is a Lean
\*     proof, and backpressure drops datagrams, which pinc already survives.

EXTENDS Naturals, FiniteSets
\* Naturals for the IDs and counts; FiniteSets for Cardinality.

CONSTANTS Admit, Liar, Max, L,
          CapGuard, AdmitGuard, DedupGuard, TieBreakGuard, MismatchGuard,
          GenGuard, RecheckGuard, HomeGuard, KeepShutGuard
\* Admit is the set of nodes this node admits. Liar says whether device 3
\* lies about its node at first. Max is the most links at once and L the
\* most links in a run. The nine switches are guards in the code: TRUE as
\* written, and each RED turns one off.

Self == 2
\* This node's ID: between the other two, so both sides of the tie-break
\* rule are reached.

Peers == {1, 3}
\* The other nodes' IDs. A proof never names this node: the bridge closes a
\* link whose hello names it (its own hello sent back) and shuts its device
\* (LinkTable::claimed), and LinkTable::proved refuses such a proof too, so
\* Self is not among them.

Devices == {1, 2, 3}
\* Three devices nearby.

Hint == [d \in Devices |-> IF d = 2 THEN 3 ELSE 1]
\* What each device says it is at first: device 1 node 1, device 2 node 3,
\* device 3 node 1. A device in range may say something else later
\* (Readvertise).

Readvertisers == {3}
\* The devices that may change what they say while in range. One is
\* enough to reach every path of LinkTable::discovered for a known device,
\* shut or not, and the one that may lie at first reaches the most.

Real == [d \in Devices |-> IF d = 2 \/ (d = 3 /\ Liar) THEN 3 ELSE 1]
\* Device 3 is really node 3 when it lies; otherwise it is node 1 too, so
\* one node is in range through two devices.

ASSUME /\ Admit \subseteq Peers
       \* the admitted nodes are among the others;
       /\ Liar \in BOOLEAN
       \* the liar switch is on or off;
       /\ Max \in 1..3 /\ L \in 1..5
       \* small bounds;
       /\ \A b \in {CapGuard, AdmitGuard, DedupGuard, TieBreakGuard,
                    MismatchGuard, GenGuard, RecheckGuard, HomeGuard,
                    KeepShutGuard} : b \in BOOLEAN
       \* and every switch is on or off.

Links == 1..L
\* The link records, by number.

NoPeer == 0
\* The value of a link's peer before its handshake proves one.

ASSUME NoPeer \notin Peers
\* and no node has that ID.

NoHome == L + 1
\* The value of a node's home before any link to it is proven: no address.

VARIABLES disc, adv, blocked, lied, wake, lk, net, misdelivered, home
\* adv: the node each device says it is now. lied: history, the devices
\* that lied since they were last reported gone.
\* disc: the devices the host says are in range. blocked: the devices shut
\* for lying, until reported gone. wake: whether the table must look at its
\* candidates again. lk: each link record. net: packets pinc sent to a link
\* address and the host has not yet taken. misdelivered: history, whether a
\* packet ever reached the wrong link. home: each node's home address, the
\* one pinc was told of and sends that node's packets to.

vars == <<disc, adv, blocked, lied, wake, lk, net, misdelivered, home>>
\* Every variable, for the stuttering steps.

States == {"free", "opening", "open", "ready", "closed"}
\* A record is unused, being opened by the host, open and in its handshake,
\* ready (handshake done, peer proven), or closed.

Link == [st : States, dev : Devices, dir : {"out", "in"}, hint : Peers \cup {NoPeer},
         peer : Peers \cup {NoPeer}, a : 0..L]
\* One link: its state, its device, who opened it, the node it was asked
\* for (none for one a device opened), its proven peer, and the address the
\* node's I/O routes to it.

Gone == [st |-> "closed", dev |-> 1, dir |-> "out", hint |-> NoPeer, peer |-> NoPeer, a |-> 0]
\* A closed record. Nothing reads a closed record again, so every one is the
\* same value: runs that differ only in what a dead link was are one state.

Fresh(l) == IF GenGuard THEN l ELSE 0
\* The address a new link record l gets: its own slot and generation, which
\* no other record shares (RED GenGuard: all share 0).

Packets == [a : 0..L, p : Peers]
\* A packet pinc sent: to address a, meant for node p.

TypeOK ==
  \* Every variable holds a value of its kind.
  /\ disc \subseteq Devices
  \* the devices in range;
  /\ adv \in [Devices -> Peers]
  \* what each device says it is;
  /\ blocked \subseteq Devices
  \* the devices shut for lying;
  /\ lied \subseteq Devices
  \* the history of lies;
  /\ wake \in BOOLEAN
  \* the look-again flag;
  /\ lk \in [Links -> Link]
  \* the link records;
  /\ net \subseteq Packets
  \* the packets in flight;
  /\ misdelivered \in BOOLEAN
  \* the history flag;
  /\ home \in [Peers -> 0..L \cup {NoHome}]
  \* and each node's home address, or none.

Init ==
  \* Nothing is in range and no link exists.
  /\ disc = {}
  \* no device is in range;
  /\ adv = Hint
  \* each device says what it says at first;
  /\ blocked = {}
  \* none is blocked;
  /\ lied = {}
  \* none has lied;
  /\ wake = FALSE
  \* nothing to look at;
  /\ lk = [l \in Links |-> [st |-> "free", dev |-> CHOOSE d \in Devices : TRUE,
                            dir |-> "out", hint |-> NoPeer, peer |-> NoPeer, a |-> 0]]
  \* every record unused (its device is a placeholder);
  /\ net = {}
  \* no packet in flight;
  /\ misdelivered = FALSE
  \* nothing went astray;
  /\ home = [p \in Peers |-> NoHome]
  \* and no node has a home yet.

Live(l) == lk[l].st \in {"opening", "open", "ready"}
\* A link that holds a place in the table.

LiveCount == Cardinality({l \in Links : Live(l)})
\* How many links hold a place.

Room == ~CapGuard \/ LiveCount < Max
\* There is room for one more link (RED CapGuard: always).

LinkToPeer(p) ==
  \* Some live link is, or is meant to be, to node p: an outbound one asked
  \* for p, or any one whose handshake proved p.
  \E l \in Links : Live(l) /\ ((lk[l].dir = "out" /\ lk[l].hint = p)
                               \/ (lk[l].st = "ready" /\ lk[l].peer = p))

LinkToDevice(d) == \E l \in Links : Live(l) /\ lk[l].dev = d
\* Some live link runs to device d.

Candidate(d) ==
  \* A device the node wants a link to: in range, not blocked, admitted
  \* (RED AdmitGuard: whatever it says), and with no link yet (RED
  \* DedupGuard: whatever links exist).
  /\ d \in disc
  \* it is in range;
  /\ d \notin blocked
  \* it is not shut for lying;
  /\ ~AdmitGuard \/ adv[d] \in Admit
  \* the node it names is admitted;
  /\ ~DedupGuard \/ (~LinkToPeer(adv[d]) /\ ~LinkToDevice(d))
  \* and there is no link to that node or that device yet.

FreeRecord == {l \in Links : lk[l].st = "free"}
\* The records not used yet.

Close(l) ==
  \* Link l closes; with RecheckGuard the table looks at its candidates
  \* again (RED: it does not).
  /\ lk' = [lk EXCEPT ![l] = Gone]
  \* the record closes;
  /\ wake' = (wake \/ RecheckGuard)
  \* and the table may need to look again.

Discover(d) ==
  \* The host reports device d in range.
  /\ d \notin disc
  \* it was not;
  /\ disc' = disc \cup {d}
  \* now it is;
  /\ wake' = TRUE
  \* and the table looks at its candidates;
  /\ UNCHANGED <<adv, blocked, lied, lk, net, misdelivered, home>>
  \* The rest stays.

Readvertise(d, p) ==
  \* Device d, in range, now says it is node p.
  /\ d \in disc
  \* it is in range;
  /\ p # adv[d]
  \* and says something new;
  /\ adv' = [adv EXCEPT ![d] = p]
  \* which the table records;
  /\ blocked' = IF KeepShutGuard THEN blocked ELSE blocked \ {d}
  \* a device shut for a lie stays shut (RED KeepShutGuard: a new claim
  \* clears it);
  /\ wake' = TRUE
  \* and the table looks at its candidates;
  /\ UNCHANGED <<disc, lied, lk, net, misdelivered, home>>
  \* The rest stays.

Lose(d) ==
  \* The host reports device d gone. Its links close on their own, below.
  /\ d \in disc
  \* it was in range;
  /\ disc' = disc \ {d}
  \* now it is not;
  /\ blocked' = blocked \ {d}
  \* and a lie it told is forgotten, so it may be tried when it comes back;
  /\ lied' = lied \ {d}
  \* in the history too;
  /\ UNCHANGED <<adv, wake, lk, net, misdelivered, home>>
  \* The rest stays.

Open(d) ==
  \* Looking at its candidates, the table asks the host for a link to d.
  /\ wake
  \* the table is looking;
  /\ Candidate(d)
  \* d is a candidate;
  /\ Room
  \* there is room;
  /\ FreeRecord # {}
  \* and a record to use (the run's bound);
  /\ LET l == CHOOSE x \in FreeRecord : \A y \in FreeRecord : x <= y
     \* the lowest unused record
     IN lk' = [lk EXCEPT ![l] = [st |-> "opening", dev |-> d, dir |-> "out", hint |-> adv[d],
                                 peer |-> NoPeer, a |-> Fresh(l)]]
  \* is now a link being opened to d, asked for to the node d says it is;
  /\ UNCHANGED <<disc, adv, blocked, lied, wake, net, misdelivered, home>>
  \* The rest stays.

Settle ==
  \* The table finds nothing more to open and stops looking.
  /\ wake
  \* it was looking;
  /\ ~\E d \in Devices : Candidate(d) /\ Room /\ FreeRecord # {}
  \* and no candidate can be opened now;
  /\ wake' = FALSE
  \* so it stops;
  /\ UNCHANGED <<disc, adv, blocked, lied, lk, net, misdelivered, home>>
  \* The rest stays.

HostOpened(l) ==
  \* The host's channel for an outbound link is up; the handshake starts.
  /\ lk[l].st = "opening"
  \* the link was being opened;
  /\ lk' = [lk EXCEPT ![l].st = "open"]
  \* now it carries the handshake;
  /\ UNCHANGED <<disc, adv, blocked, lied, wake, net, misdelivered, home>>
  \* The rest stays.

HostFail(l) ==
  \* The host could not open the channel.
  /\ lk[l].st = "opening"
  \* the link was being opened;
  /\ Close(l)
  \* and it closes;
  /\ UNCHANGED <<disc, adv, blocked, lied, net, misdelivered, home>>
  \* The rest stays.

Inbound(d) ==
  \* A nearby device opened a channel to this node.
  /\ FreeRecord # {}
  \* a record is left in this run;
  /\ LET l == CHOOSE x \in FreeRecord : \A y \in FreeRecord : x <= y
     \* the lowest unused record
     IN IF Room
        \* with room
        THEN lk' = [lk EXCEPT ![l] = [st |-> "open", dev |-> d, dir |-> "in", hint |-> NoPeer,
                                      peer |-> NoPeer, a |-> Fresh(l)]]
        \* the channel is taken and its handshake starts;
        ELSE lk' = [lk EXCEPT ![l] = Gone]
        \* else it is shut at once;
  /\ UNCHANGED <<disc, adv, blocked, lied, wake, net, misdelivered, home>>
  \* The rest stays.

OpenerOf(l, p) == IF lk[l].dir = "out" THEN Self ELSE p
\* The node that opened link l, whose peer is p: this node for an outbound
\* link, the peer for an inbound one.

Prove(l) ==
  \* pinc's handshake on link l finishes: it proves the device is Real[dev].
  /\ lk[l].st = "open"
  \* the link was in its handshake;
  /\ LET d == lk[l].dev
         \* its device
         p == Real[d]
         \* the node the handshake proved
         rival == {x \in Links : x # l /\ lk[x].st = "ready" /\ lk[x].peer = p}
         \* the ready links already to that node
         at == IF HomeGuard /\ home[p] # NoHome THEN home[p] ELSE lk[l].a
         \* the address the link has once ready: its node's home when there
         \* is one (RED HomeGuard: its own)
         home2 == IF home[p] = NoHome THEN [home EXCEPT ![p] = lk[l].a] ELSE home
         \* a node proven for the first time makes this link's address its
         \* home, which pinc is told of
     IN IF MismatchGuard /\ lk[l].dir = "out" /\ p # lk[l].hint
        \* The device lied about which node it is, checked against the node
        \* the link was asked for, which the link keeps even once its device
        \* is reported gone:
        THEN /\ Close(l)
             \* the link closes,
             /\ blocked' = IF d \in disc THEN blocked \cup {d} ELSE blocked
             /\ lied' = IF d \in disc THEN lied \cup {d} ELSE lied
             \* and a device still in range is not tried again until it is
             \* gone (one already gone was forgotten, lie and all);
             /\ UNCHANGED home
        ELSE IF p \notin Admit
        \* pinc's admission refuses the node:
        THEN /\ Close(l)
             \* the link closes;
             /\ UNCHANGED <<blocked, lied, home>>
        ELSE IF TieBreakGuard /\ rival # {}
        \* Another ready link runs to the same node: keep the one the lower
        \* node ID opened, and the older one when both have the same opener.
        THEN LET r == CHOOSE x \in rival : TRUE
                 \* the rival (at most one: the rule keeps one per node)
             IN IF OpenerOf(l, p) < OpenerOf(r, p)
                \* this link's opener is the lower node ID:
                THEN /\ lk' = [lk EXCEPT ![l].st = "ready", ![l].peer = p, ![l].a = at,
                                          ![r] = Gone]
                     \* this one is kept at the home address, and the rival
                     \* closes (in the code it first takes this one's old
                     \* address, which nothing was told of, and
                     \* Node::link_proved in local_link/bridge.rs stops
                     \* handing pinc what it carries at once, so to pinc it is
                     \* gone in this same step),
                     /\ home' = home2
                     \* (the rival was ready, so the node has a home already)
                     /\ wake' = (wake \/ RecheckGuard)
                     \* which frees a place;
                     /\ UNCHANGED <<blocked, lied>>
                ELSE /\ Close(l)
                     \* else (a higher or the same opener) the older rival
                     \* is kept and this one closes;
                     /\ UNCHANGED <<blocked, lied, home>>
        ELSE /\ lk' = [lk EXCEPT ![l].st = "ready", ![l].peer = p, ![l].a = at]
             \* no rival (RED TieBreakGuard: whatever rivals): the link is
             \* ready to the proven node, at its home address;
             /\ home' = home2
             \* the node has a home from now on;
             /\ UNCHANGED <<blocked, lied, wake>>
  /\ UNCHANGED <<disc, adv, net, misdelivered>>
  \* The rest stays.

RadioDrop(l) ==
  \* The channel of a live link drops.
  /\ Live(l)
  \* the link was live;
  /\ Close(l)
  \* and it closes;
  /\ UNCHANGED <<disc, adv, blocked, lied, net, misdelivered, home>>
  \* The rest stays.

Send(p) ==
  \* pinc sends a packet to node p, at p's home address: the one it was
  \* told of.
  /\ home[p] # NoHome
  \* pinc knows an address for p;
  /\ net = {}
  \* one packet in flight at a time is enough to see one go astray;
  /\ net' = net \cup {[a |-> home[p], p |-> p]}
  \* the packet is in flight;
  /\ UNCHANGED <<disc, adv, blocked, lied, wake, lk, misdelivered, home>>
  \* The rest stays.

Route(m) ==
  \* The node's I/O takes a packet in flight and hands it to the live link
  \* with that address, or drops it when there is none.
  /\ m \in net
  \* the packet is in flight;
  /\ net' = net \ {m}
  \* it leaves;
  /\ misdelivered' = (misdelivered \/
       \E l \in Links : Live(l) /\ lk[l].a = m.a /\ Real[lk[l].dev] # m.p)
  \* and if it lands on a live link whose device is another node, it went
  \* astray;
  /\ UNCHANGED <<disc, adv, blocked, lied, wake, lk, home>>
  \* The rest stays.

Next ==
  \* One step of the host, the table, pinc or the radio.
  \/ \E d \in Devices : Discover(d) \/ Lose(d) \/ Open(d) \/ Inbound(d)
  \* a device comes or goes, the table opens a link, a device dials in;
  \/ \E d \in Readvertisers, p \in Peers : Readvertise(d, p)
  \* a device says it is another node;
  \/ Settle
  \* the table stops looking;
  \/ \E l \in Links : HostOpened(l) \/ HostFail(l) \/ Prove(l) \/ RadioDrop(l)
  \* the host opens or fails a link, a handshake ends, a channel drops;
  \/ \E p \in Peers : Send(p)
  \* pinc sends;
  \/ \E m \in net : Route(m)
  \* or a packet is routed.

Fairness ==
  \* What is sure to happen eventually, once it can.
  /\ \A d \in Devices : WF_vars(Open(d))
  \* the table opens a candidate it keeps being able to open;
  /\ WF_vars(Settle)
  \* it stops looking once there is nothing to open;
  /\ \A l \in Links : WF_vars(HostOpened(l) \/ HostFail(l))
  \* the host settles every channel it was asked for;
  /\ \A l \in Links : WF_vars(Prove(l))
  \* and every handshake ends.

Spec == Init /\ [][Next]_vars /\ Fairness
\* Start empty, take steps, and make the progress above.

INV_Cap ==
  \* Never more than Max links at once.
  LiveCount <= Max

INV_AdmittedOnly ==
  \* Every link the node asked for names a node it admits.
  \A l \in Links : (Live(l) /\ lk[l].dir = "out") => lk[l].hint \in Admit

INV_OneOutboundPerPeer ==
  \* The node never has two links it asked for to the same node.
  \A l, m \in Links :
    (l # m /\ Live(l) /\ Live(m) /\ lk[l].dir = "out" /\ lk[m].dir = "out")
      => lk[l].hint # lk[m].hint

INV_OneReadyPerPeer ==
  \* After the handshake, at most one working link per node.
  \A l, m \in Links :
    (l # m /\ lk[l].st = "ready" /\ lk[m].st = "ready") => lk[l].peer # lk[m].peer

INV_NoLiar ==
  \* No ready outbound link runs to a device that lied, and no live link
  \* runs to a device blocked for lying.
  /\ \A l \in Links : (lk[l].st = "ready" /\ lk[l].dir = "out") => Real[lk[l].dev] = lk[l].hint
  \* a ready link asked for a device that told the truth;
  /\ \A l \in Links : (Live(l) /\ lk[l].dir = "out") => lk[l].dev \notin blocked
  \* and no live link was asked for a blocked device.

INV_ShutUntilLost ==
  \* No live link the node asked for runs to a device that lied since it
  \* was last reported gone, whatever it has said since.
  \A l \in Links : (Live(l) /\ lk[l].dir = "out") => lk[l].dev \notin lied

INV_NoMisdelivery ==
  \* No packet ever reached a link to a node it was not meant for.
  ~misdelivered

INV_PathKept ==
  \* Every working link to a node is at that node's home address, so the
  \* packets pinc sends the node reach the link that carries it now.
  \A l \in Links : lk[l].st = "ready" => lk[l].a = home[lk[l].peer]

Openable(d) == Candidate(d) /\ Room /\ FreeRecord # {}
\* The table could open d right now.

LIVE_CandidateOpens ==
  \* A device the table could open is opened, or stops being one.
  \A d \in Devices : Openable(d) ~> ~Openable(d)

====
