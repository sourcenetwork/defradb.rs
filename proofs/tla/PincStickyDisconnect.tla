---- MODULE PincStickyDisconnect ----
\* The story, in plain words.
\*
\* Two or three DefraDB nodes talk to each other over pinc, the layer that
\* carries a link between two peers. Each node keeps two lists of peer names:
\*
\*   blocked  the peers this node hung up on for good. The operator asks for
\*            this with DisconnectPeers. A blocked peer is refused in every
\*            direction -- it may not dial in and this node will not dial out
\*            to it -- so a blocked peer and this node are never linked.
\*   quiet    the peers that hung up on this node. A node learns this from the
\*            end of a link: the peer closed it with close code 8 ("I am
\*            disconnecting you"), so this node notes the peer and stops
\*            dialing it. It still lets the peer dial in; when the peer does,
\*            the name leaves the quiet list (the peer came back on its own,
\*            which is the peer lifting its own block).
\*
\* Every link is born with a serial: a number that only grows, so a node can
\* tell an old link from the one it holds now. The end of a link is read late,
\* by the node that kept the connection, after the connection is gone. So a
\* node can hang up on a peer, come back with a newer link, and only then read
\* the old link's close. That close is history, not news: it quiets the peer
\* only if no newer link to that peer exists (`Node::has_newer_link`).
\*
\* Two pieces of the model are not the node's memory, because the checks need
\* the truth and not what a node happens to know:
\*   owed      every hang-up ever placed, as <<the node that hung up, the node
\*             hung up on>>. It never forgets, so it can tell whether a name in
\*             blocked or quiet really came from a hang-up.
\*   told      the closes a node read and did not dismiss as history, as
\*             <<reader, hanger, serial of the closed link>>. A close can only be
\*             sent over a live link, so a hang-up with no link up tells the peer
\*             nothing and the peer is refused at the door instead.
\*   resumed   the quiet entries a node cleared by taking the hanger back, as
\*             <<reader, hanger, serial>>. A resume answers that hang-up for
\*             good, so a later read of an older close cannot unlearn it.
\* Keeping `owed` apart from `quiet` is what lets the model say "the peer never
\* learned" and then check whether the peer still dials.
\*
\* pinc asks one hook before it serves or starts a session, and names the
\* direction: Inbound (a peer dialed us) or Outbound (we dial a peer). The hook
\* answers from the two lists. pinc remembers the answer for a while, so a
\* later event does not ask again; whenever a list changes, the node tells pinc
\* to forget what it holds for that peer. That memory is the point of the
\* model: a dial can be *decided* while the peer is still welcome and *land*
\* after the operator hung up on it, and the forgotten answer is what makes
\* the landing refuse it. Here the clock that separates the two is abstracted
\* into a comparison: a landing that used a remembered allow which the lists
\* would now refuse is exactly a dial that landed late.
\*
\* What can happen:
\*   - the operator hangs up on a peer (DisconnectPeers). The node notes the
\*     peer, closes the link with code 8 and forgets the cached answer. The
\*     peer reads that close later, in its own step: it notes this node as quiet
\*     (unless a newer link makes the close history) and forgets its cached
\*     answer. Hanging up twice on the same peer changes nothing.
\*   - a link drops or times out: neither list changes.
\*   - a node restarts: everything it held in memory is gone (both lists, the
\*     names it was handed, the cached answers, the closes it had not read
\*     yet), and its links are gone.
\*   - a node explicitly connects to a peer (the adapter's connect_peer, and
\*     add_replicator with it): the node takes the peer off both its lists,
\*     forgets the cached answer and dials. This is the only lift.
\*   - a node dials a peer on its own: a plain dial (replicator retry, the
\*     manage requester), an internal dial (requests, syncs), or a peer
\*     exchange dial for an address another node handed over. None of these
\*     lifts anything, and every one of them goes through the hook, which
\*     refuses it if the peer is blocked, or quiet while this node dials.
\*   - a node hands another the address of a third, and the receiver dials it.
\*     The exchange itself checks nothing beyond the address (known_or_barred
\*     rejects only the node itself, a linked peer and a revoked peer); the
\*     gate is consulted by the hook when the dial is made, and the landing
\*     refuses a peer that was hung up on in between.
\*
\* A dial is two events here because it is two in the code: the decision (the
\* hook answers and the answer is remembered) and, later, the landing (the
\* session starts and the link comes up). An explicit connect is one event: it
\* lifts and dials in the one command.
\*
\* What must never happen:
\*   1. while a node has a peer blocked (or the peer has it blocked), no link
\*      between them is up -- INV_BlockedNeverLinked;
\*   2. a node starts a dial that lifts nothing toward a peer on its own
\*      blocked or quiet list: the hook is consulted for every such dial, and
\*      the peer that hung up keeps its own dials off once it knows --
\*      INV_QuietNeverDialsOut -- which is what INV_HangUpTellsPeer makes sure
\*      it comes to know;
\*   3. a name enters a list only through DisconnectPeers (blocked) or a code-8
\*      close by that peer (quiet): a plain drop quiets nobody --
\*      INV_DropQuietsNothing;
\*   4. an explicit connect to a peer that has not blocked this node brings the
\*      link up, every time one is made: the peer's quiet list never refuses
\*      the call and this node's own block never refuses its own explicit dial
\*      -- INV_ExplicitConnectWins;
\*   5. no landing uses a remembered allow that the lists would now refuse: a
\*      dial decided before a hang-up never brings the link up across it --
\*      INV_LateDialRefused -- and pinc never holds such a stale answer at all
\*      -- INV_NoStaleCache;
\*   6. a peer that came back with a newer link is never put back on the quiet
\*      list by the old link's close -- INV_StaleCloseNeverRequiets;
\*   7. a peer that was hung up on over a live link always learns of it, so it
\*      can stop dialing: every code-8 close it reads makes it quiet, unless a
\*      newer link made that close history -- INV_HangUpTellsPeer.
\*
\* A node that restarted forgets, so the model does not fault it for dialing a
\* peer that hung up on it before the restart: it cannot know. The peer still
\* refuses it at the door, which invariant 1 keeps honest.
\*
\* Code it models:
\*   crates/database/p2p/src/pinc/disconnect_gate.rs  PeerFifo::insert/remove/
\*       contains, DisconnectGate::block, quiet, lift, clear_quiet, admits,
\*       may_dial, PincAdmission::admit, MAX_GATED_PEERS
\*   crates/database/p2p/src/pinc/endpoint.rs  Node::hang_up (DisconnectPeers),
\*       Command::Dial and its `explicit` flag, Node::accept_loop,
\*       Node::hung_up_on, Node::has_newer_link, CLOSE_DISCONNECTED = 8
\*   crates/database/p2p/src/pinc/serve.rs  Node::serve_connection (quiet on a
\*       code-8 close, only when no newer link to the peer exists)
\*   crates/database/p2p/src/pinc/exchange.rs  Node::known_or_barred,
\*       Node::learn_peers
\*   crates/database/p2p/src/pinc/transport.rs  PincTransport::dial_explicit
\*   crates/surfaces/p2p-adapter/src/pinc.rs  connect_peer, add_replicator
\*
\* A run may name the nodes that take steps (`Active`); a node outside it is a
\* relay: it keeps the links peers dial into it over and hands addresses on to
\* them (peer exchange is open to every node, as it is in the code), but it
\* neither hangs up, dials, restarts nor reads a close. The two-node run makes
\* every node active, so nothing is left out there; the three-node run uses it
\* to keep the search inside its minute while still walking the relay path of
\* the peer exchange.
\*
\* Abstracted away: the allowlist (every peer the gate does not refuse is
\* admitted, so the gate is the only refuser), the 30 s lifetime of a cached
\* answer (here it is kept until a change drops it; a remembered deny answers
\* exactly as a fresh ask would, so only allows are remembered), the Gossip
\* direction (it opens no link, and it answers like Inbound for both lists:
\* refused while blocked, admitted while quiet), and the size of the two lists
\* (MAX_GATED_PEERS and the eviction of the oldest live peer; proofs/lean/
\* DisconnectGate.lean covers the FIFO and its capacity). An eviction is a
\* removal: the gate tells pinc to forget its cached answer for the evicted
\* peer through the same `admission_changed`, exactly as a lift or a quiet
\* does, so the model's remove path covers it and only the eviction order is
\* left to the Lean proof.
EXTENDS Naturals, FiniteSets

CONSTANTS
  Nodes,              \* the nodes in the network (2 or 3)
  InboundRefused,     \* a blocked peer is refused Inbound too (the real code); FALSE plants the bug
  CloseCode,          \* a deliberate close carries code 8, so the peer quiets us (the real code); FALSE plants the bug
  CacheDropped,       \* a list change makes the node forget its cached answer (the real code); FALSE plants the bug
  QuietAdmitsInbound, \* a quiet peer may still dial in (the real code); FALSE plants the bug
  DropQuiets,         \* a plain drop or a timeout quiets the peer (a planted bug)
  ExplicitLifts,      \* an explicit dial takes the peer off both lists (the real code); FALSE plants the bug
  NewerLinkGuard,     \* a code-8 close is ignored when a newer link to that peer exists (the real code); FALSE plants the bug
  MaxSerial,          \* how many links may ever come up, so the model stays finite
  MaxCached,          \* how many remembered answers may stand at once, so the model stays small
  MaxBoot,            \* how many restarts a node may take in a run, so the model stays finite
  Active,             \* the nodes that take steps; a node outside it only gets dialed into
  Passive             \* nodes that only relay addresses in this run: they gate nobody and dial nobody

\* At least two nodes, or there is nobody to talk to.
ASSUME Cardinality(Nodes) >= 2
ASSUME MaxSerial \in Nat \ {0}
ASSUME MaxCached \in Nat
ASSUME MaxBoot \in Nat \ {0}
ASSUME Active \subseteq Nodes
ASSUME Active # {}
\* Every switch is a switch.
ASSUME {InboundRefused, CloseCode, CacheDropped, QuietAdmitsInbound, DropQuiets, ExplicitLifts, NewerLinkGuard} \subseteq BOOLEAN

\* The directions the hook is asked in. Gossip is in the code too; it opens no
\* link and answers like Inbound, so no action asks it here.
Directions == {"Inbound", "Outbound"}

\* An unordered pair, stored as the two node names in a set: the key of a link.
Pairs == {s \in SUBSET Nodes : Cardinality(s) = 2}

\* The (node, peer, direction) triples a cached answer is held for.
CacheDom == {c \in Nodes \X Nodes \X Directions : c[1] # c[2]}

\* How a link came up: by an explicit dial, or by one of the three dials that
\* lift nothing. A live link is stored as <<kind, serial>>; serials start at 1.
LinkKinds == {"explicit", "plain", "internal", "pex"}
\* The dials that lift nothing: the only ones that go through the hook alone.
DialKinds == {"plain", "internal", "pex"}
\* A link is down, or it is up with the kind that raised it and its serial.
Links == {"down"} \cup (LinkKinds \X (1..MaxSerial))

\* A dial that was decided and has not landed yet. `barred` is the answer at the
\* moment of the decision: was the dialer barred from calling that peer by its
\* own two lists? A hang-up that lands afterwards is not the decision's fault.
PendingDials ==
  {[from |-> n, to |-> p, kind |-> k, barred |-> bb] :
     n, p \in Nodes, k \in DialKinds, bb \in BOOLEAN}

VARIABLES
  blocked,          \* blocked[n]: the peers n hung up on, refused in every direction
  quietS,           \* quietS: the quiet lists, as <<node, peer, serial of the close it rests on>>>
  owed,             \* owed: every hang-up ever placed, as <<hanger, hung up on>>
  told,             \* told: the closes a node read and did not dismiss, as <<reader, hanger, serial>>
  resumed,          \* resumed: the quiet entries a reader cleared by taking the hanger back, as <<reader, hanger, serial>>
  known,            \* known[n]: the peer names n can dial: the links it holds and the addresses it was handed
  links,            \* links[{a,b}]: <<how the link came up, its serial>>, or "down"
  serials,          \* how many links have come up so far; the next one gets serials + 1
  closeSeen,        \* closes sent but not read yet, as <<reader, hanger, serial of the closed link>>
  boot,             \* boot[n]: how many times n has restarted (a restart must be visible in the state)
  cache,            \* cache: the (node, peer, direction) allows pinc remembers
  pending,          \* the dials decided and not yet landed
  explicitFailed,   \* an explicit connect that should have brought the link up did not
  lateLanded        \* some landing used a remembered allow the lists now refuse

\* Every variable, for stuttering steps.
vars == <<blocked, quietS, owed, told, resumed, known, links, serials, closeSeen,
          boot, cache, pending, explicitFailed, lateLanded>>

\* The key a link between a and b is stored under.
LinkKey(a, b) == {a, b}

\* The link between a and b is up.
Linked(a, b) == a # b /\ links[LinkKey(a, b)] # "down"

\* How the link between a and b came up, or "down" (a node has no link to
\* itself).
WhyLinked(a, b) ==
  IF a = b \/ links[LinkKey(a, b)] = "down" THEN "down" ELSE links[LinkKey(a, b)][1]

\* The serial of the link between a and b, 0 while it is down.
Ser(a, b) ==
  IF a = b \/ links[LinkKey(a, b)] = "down" THEN 0 ELSE links[LinkKey(a, b)][2]

\* Whether a link newer than serial s to peer q is up at t: q came back after
\* that link ended, so that link's close is history (Node::has_newer_link).
HasNewer(t, q, s) == Linked(t, q) /\ Ser(t, q) > s

\* The larger of two serials.
Newest(a, b) == IF a > b THEN a ELSE b

\* The largest serial in a set of serials, 0 when it is empty.
MaxSerialIn(ss) ==
  IF ss = {} THEN 0
  ELSE CHOOSE m \in ss : \A s \in ss : s <= m

\* The newest serial of the closes reader has read from hanger, 0 if none.
ToldOf(reader, hanger) ==
  MaxSerialIn({s \in 1..MaxSerial : <<reader, hanger, s>> \in told})

\* The newest serial of the quiet entries reader cleared by taking hanger back,
\* 0 if none.
ResumedOf(reader, hanger) ==
  MaxSerialIn({s \in 1..MaxSerial : <<reader, hanger, s>> \in resumed})

\* Is p on n's quiet list?
IsQuiet(n, p) == \E s \in 1..MaxSerial : <<n, p, s>> \in quietS

\* The serial of the close n's quiet entry for p rests on, 0 if p is not on it.
QuietSerial(n, p) ==
  MaxSerialIn({s \in 1..MaxSerial : <<n, p, s>> \in quietS})

\* The quiet lists with p on n's quiet list, resting on close serial s (an
\* older entry for the same pair is replaced).
SetQuiet(q, n, p, s) ==
  {x \in q : ~(x[1] = n /\ x[2] = p)} \cup {<<n, p, s>>}

\* The quiet lists with the entry for <<n, p>> gone.
ClearQuiet(q, n, p) == {x \in q : ~(x[1] = n /\ x[2] = p)}

\* n's quiet list, as a plain set of peer names.
QSet(n) == {p \in Nodes : IsQuiet(n, p)}

\* The hook's answer for a node whose blocked set is bs and whose quiet set is
\* qs, about peer p, in direction dir. A blocked peer is refused in every
\* direction, Inbound included (unless the InboundRefused bug lets it in). A
\* quiet peer is refused only when the node dials it, except under the
\* QuietAdmitsInbound bug, which refuses it Inbound as well.
RefusedIn(bs, qs, p, dir) ==
  \/ /\ p \in bs
     /\ (dir # "Inbound" \/ InboundRefused)
  \/ /\ p \in qs
     /\ (\/ dir = "Outbound"
         \/ /\ dir = "Inbound"
            /\ ~QuietAdmitsInbound)

\* The hook's answer for the lists the node holds now.
Verdict(n, p, dir) ==
  IF RefusedIn(blocked[n], QSet(n), p, dir) THEN "deny" ELSE "allow"

\* The answer the node uses: a remembered allow if pinc holds one for that peer
\* and direction, else a fresh ask. Only allows are remembered: a remembered
\* deny answers exactly as a fresh ask would while the lists stand, and every
\* list change forgets the answer anyway, so this drops no behaviour.
Cached(n, p, dir) ==
  IF <<n, p, dir>> \in cache THEN "allow" ELSE Verdict(n, p, dir)

\* The cache c with the answer for (n, p, dir) remembered. An allow is held
\* while there is room among MaxCached answers (pinc's cache is bounded too);
\* a deny is not remembered at all, and a full cache never forgets an allow it
\* holds, so a bug cannot hide behind the bound.
WithCache(c, n, p, dir, v) ==
  LET key == <<n, p, dir>>
  IN  IF v # "allow" THEN c \ {key}
      ELSE IF key \in c \/ Cardinality(c) < MaxCached THEN c \cup {key} ELSE c

\* Would the lists refuse, for the dialer or the target, an answer that the
\* landing used? That is exactly a remembered allow that outlived the lists it
\* came from; the CacheDropped bug is what lets one survive.
StaleAnswer(n, p, a, b) ==
  (a = "allow" /\ Verdict(n, p, "Outbound") = "deny")
  \/ (b = "allow" /\ Verdict(p, n, "Inbound") = "deny")

\* The node n forgets every answer it holds about peer p: admission_changed(p)
\* drops the cached answer for both directions. An eviction from either list is
\* a removal, and drops it too.
DropCacheFor(c, n, p) ==
  c \ {<<n, p, "Inbound">>, <<n, p, "Outbound">>}

\* The node n tells pinc to forget what it holds for peer p, unless the
\* CacheDropped bug keeps the stale answer alive.
Changed(c, n, p) == IF CacheDropped THEN DropCacheFor(c, n, p) ELSE c

\* Was n barred from calling p at this moment? Its own block bars it, and so
\* does its own quiet list. Nothing else does: what the peer holds is the
\* peer's business, and its hook refuses the call at the door. A close n has
\* not read yet is not something n can act on.
BarredAt(n, p) == p \in blocked[n] \/ IsQuiet(n, p)

\* The model's bound on the state, used by the three-node configuration only.
\* Each node gates at most one peer, two links may stand at once (one between
\* the two acting nodes, one to the relay), one address has been handed over,
\* and one close is on its way -- enough for every race this model has, and the
\* same way ExplicitDisconnect bounds its state, which keeps TLC inside its
\* minute. A node in Passive only relays addresses in that configuration: it
\* gates nobody, dials nothing on its own, and remembers no answer, so it
\* cannot hide a bug from the two nodes that do act. It does keep the links its
\* peers dial into it over, so the relay path of the peer exchange (one node
\* handing over an address it learned from the relay) is walked. (A fully
\* active third node multiplies the state space past the minute; the races it
\* could add are the same shape between a different pair.) The invariants are
\* quantified over every peer pair regardless, and the unbounded sets and
\* their capacity are the Lean proof's.
StateBound ==
  \* One node gates one peer, one link stands at a time (with the two addresses
  \* that link teaches), and one hang-up is in play with one close on its way,
  \* one read and one resume. A second round of the same race is the same race
  \* again, so one round is the bound (ExplicitDisconnect bounds its state the
  \* same way). A node restarts at most once. The relay is walked one link at a
  \* time: a link to the relay, the address that gave, then the dial to it.
  /\ \A n \in Nodes : Cardinality(blocked[n]) <= 1
  /\ \A n \in Nodes : Cardinality(QSet(n)) <= 1
  \* one quiet entry in the whole network: one hang-up is one hang-up, and a
  \* second one would be the same race between a different pair
  /\ Cardinality({q \in Nodes \X Nodes : IsQuiet(q[1], q[2])}) <= 1
  /\ \A n \in Nodes : boot[n] <= 1
  \* a link teaches both ends the other's address, so one link is two names
  /\ Cardinality({q \in Nodes \X Nodes :
                    \E n \in Nodes : q[1] = n /\ q[2] \in known[n]}) <= 2
  /\ Cardinality({s \in Pairs : links[s] # "down"}) <= 1
  /\ Cardinality(cache) <= MaxCached
  /\ Cardinality(owed) <= 1
  /\ Cardinality(closeSeen) <= 1
  /\ Cardinality(told) <= 1
  /\ Cardinality(resumed) <= 1
  /\ \A n \in Nodes \ Active : blocked[n] = {} /\ QSet(n) = {} /\ known[n] = {}
  /\ \A n, p \in Nodes : n \in Passive \/ p \in Passive => <<n, p>> \notin owed

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ blocked \in [Nodes -> SUBSET Nodes]
  /\ quietS \subseteq Nodes \X Nodes \X (1..MaxSerial)
  \* one entry per (node, peer): the newest close wins
  /\ \A a, b \in Nodes :
       Cardinality({s \in 1..MaxSerial : <<a, b, s>> \in quietS}) <= 1
  /\ owed \subseteq Nodes \X Nodes
  /\ told \subseteq Nodes \X Nodes \X (1..MaxSerial)
  /\ resumed \subseteq Nodes \X Nodes \X (1..MaxSerial)
  /\ known \in [Nodes -> SUBSET Nodes]
  /\ links \in [Pairs -> Links]
  /\ serials \in 0..MaxSerial
  /\ closeSeen \subseteq Nodes \X Nodes \X (1..MaxSerial)
  /\ boot \in [Nodes -> 0..MaxBoot]
  /\ cache \subseteq CacheDom
  /\ pending \subseteq PendingDials
  /\ explicitFailed \in BOOLEAN
  /\ lateLanded \in BOOLEAN

\* Nothing has happened yet: no lists, no links, no remembered answers, and
\* nobody was handed an address.
Init ==
  /\ blocked = [n \in Nodes |-> {}]
  /\ quietS = {}
  /\ owed = {}
  /\ told = {}
  /\ resumed = {}
  /\ known = [n \in Nodes |-> {}]
  /\ links = [s \in Pairs |-> "down"]
  /\ serials = 0
  /\ closeSeen = {}
  /\ boot = [n \in Nodes |-> 0]
  /\ cache = {}
  /\ pending = {}
  /\ explicitFailed = FALSE
  /\ lateLanded = FALSE

\* The operator hangs up on p (Command::Disconnect -> Node::hang_up). n blocks
\* p, closes the link to it with code 8 and forgets its cached answer for p.
\* The close itself is not read here: it is queued in closeSeen and p reads it
\* in HandleClose, as its own step, because the end of a connection is read
\* after the connection is gone -- possibly after p reconnected.
\* Hanging up on a peer already blocked changes nothing.
Disconnect(n, p) ==
  /\ n # p
  /\ p \notin blocked[n]
  /\ LET s == Ser(n, p)
         c1 == Changed(cache, n, p)
     IN /\ blocked' = [blocked EXCEPT ![n] = blocked[n] \cup {p}]
        \* the hang-up is recorded; whether p ever learns of it is
        \* HandleClose's business with the close code
        /\ owed' = owed \cup {<<n, p>>}
        /\ links' = [links EXCEPT ![LinkKey(n, p)] = "down"]
        \* a live link is closed with code 8, which p has yet to read; with no
        \* link up there is nothing to close and p cannot be told
        /\ closeSeen' = IF s > 0 THEN closeSeen \cup {<<p, n, s>>} ELSE closeSeen
        /\ cache' = c1
        /\ UNCHANGED <<quietS, told, resumed, known, serials, boot, pending,
                       explicitFailed, lateLanded>>

\* A link drops or times out. Neither list changes and no cached answer is
\* forgotten, since nothing about the peer changed. The DropQuiets bug treats
\* this close as a deliberate one and quiets both ends, naming the serial the
\* link had.
LinkLost(n, p) ==
  /\ n # p
  /\ Linked(n, p)
  /\ LET s == Ser(n, p)
     IN /\ links' = [links EXCEPT ![LinkKey(n, p)] = "down"]
        /\ quietS' = IF DropQuiets
                     THEN SetQuiet(SetQuiet(quietS, n, p, s), p, n, s)
                     ELSE quietS
        /\ UNCHANGED <<blocked, owed, told, resumed, known, serials, closeSeen,
                       boot, cache, pending, explicitFailed, lateLanded>>

\* One node reads the end of one of its links: the close carried code 8, sent
\* by q, on the link with serial s. If a newer link to q is up, that close is
\* history and changes nothing (`Node::has_newer_link`; the NewerLinkGuard bug
\* drops the check and re-quiets a peer that already came back). Otherwise q
\* hung up on this node: q goes on the quiet list with the close's serial and
\* pinc forgets the cached answer for it. A close that does not say why (no
\* code 8) teaches nothing.
HandleClose(t, q, s) ==
  /\ <<t, q, s>> \in closeSeen
  /\ LET heard == CloseCode
         history == NewerLinkGuard /\ HasNewer(t, q, s)
         quietNow == heard /\ ~history
         c1 == IF quietNow THEN Changed(cache, t, q) ELSE cache
     IN /\ closeSeen' = closeSeen \ {<<t, q, s>>}
        \* t has read the close; unless a newer link made it history, it counts
        \* as told even when it said nothing about why (that is the planted bug)
        /\ told' = IF history THEN told ELSE told \cup {<<t, q, s>>}
        \* closes can be read out of order after a reconnect; the entry keeps
        \* the newest close it rests on, so a late read of an older close never
        \* lowers it
        /\ quietS' = IF quietNow
                    THEN SetQuiet(quietS, t, q, Newest(QuietSerial(t, q), s))
                    ELSE quietS
        /\ cache' = c1
        /\ UNCHANGED <<blocked, owed, resumed, known, links, serials, boot,
                       pending, explicitFailed, lateLanded>>

\* A node restarts. Everything it held in memory is gone: both lists, what it
\* was told about hang-ups, the addresses it was handed, the cached answers,
\* the closes it had not read yet, its links and the hang-ups it placed. The
\* hang-ups other nodes placed on it stay in force (they are those nodes'
\* memory), and the model's record of them (owed, told) is history.
Restart(n) ==
  /\ boot[n] < MaxBoot
  /\ boot' = [boot EXCEPT ![n] = @ + 1]
  /\ blocked' = [blocked EXCEPT ![n] = {}]
  /\ quietS' = {x \in quietS : x[1] # n}
  /\ known' = [known EXCEPT ![n] = {}]
  /\ cache' = {k \in cache : k[1] # n /\ k[2] # n}
  /\ links' = [s \in Pairs |-> IF n \in s THEN "down" ELSE links[s]]
  /\ closeSeen' = {r \in closeSeen : r[1] # n}
  /\ pending' = {d \in pending : d.from # n /\ d.to # n}
  \* what n had read, dismissed and taken back is forgotten with everything
  \* else; the truth about the hang-ups themselves (owed) stays
  \* what n had read and taken back is forgotten with everything else; the
  \* truth about the hang-ups themselves (owed) stays
  /\ told' = {r \in told : r[1] # n}
  /\ resumed' = {r \in resumed : r[1] # n}
  /\ UNCHANGED <<owed, serials, explicitFailed, lateLanded>>

\* A peer exchange: m, linked to n, hands n the address of q. Learning a name
\* dials nobody.
Exchange(n, m, q) ==
  /\ n # m
  /\ q # n
  /\ q # m
  /\ Linked(n, m)
  /\ known' = [known EXCEPT ![n] = known[n] \cup {q}]
  /\ UNCHANGED <<blocked, quietS, owed, told, resumed, links, serials, closeSeen,
                 boot, cache, pending, explicitFailed, lateLanded>>

\* A node decides to dial a peer on its own: a plain dial, an internal dial or
\* a peer exchange dial. Nothing is lifted, and the exchange dial is decided
\* here exactly like the others -- the exchange does not skip a gated peer, the
\* hook refuses it. The hook answers and the answer is remembered. The dial
\* does not land here; it lands in LandDial, so a hang-up can take hold in
\* between.
DecideDial(n, p, kind) ==
  /\ n # p
  /\ kind \in DialKinds
  /\ ~Linked(n, p)
  /\ Cardinality(pending) = 0
  /\ (kind = "pex" => p \in known[n])
  /\ Verdict(n, p, "Outbound") = "allow"
  /\ cache' = WithCache(cache, n, p, "Outbound", "allow")
  /\ pending' = {[from |-> n, to |-> p, kind |-> kind, barred |-> BarredAt(n, p)]}
  /\ UNCHANGED <<blocked, quietS, owed, told, resumed, known, links, serials,
                 closeSeen, boot, explicitFailed, lateLanded>>

\* The decided dial lands. The dialer's side uses the answer it holds (the
\* remembered one, or a fresh ask if it was dropped); the target's side asks
\* its own hook Inbound. Only when both allow does the link come up, with a new
\* serial, and a landing that a remembered allow let through although the lists
\* would refuse it now is recorded as a late dial. A target that accepts a peer
\* it had quiet takes it off the quiet list and forgets its cached answer for
\* it: the peer came back on its own.
LandDial ==
  \E d \in pending :
    LET n == d.from
        p == d.to
        a == Cached(n, p, "Outbound")
        b == Cached(p, n, "Inbound")
        lands == a = "allow" /\ b = "allow"
        stale == StaleAnswer(n, p, a, b)
        accepts == lands /\ IsQuiet(p, n)
        up == lands /\ ~Linked(n, p) /\ serials < MaxSerial
        c1 == WithCache(WithCache(cache, n, p, "Outbound", a),
                        p, n, "Inbound", b)
        c2 == IF accepts THEN Changed(c1, p, n) ELSE c1
    IN  /\ pending' = pending \ {d}
        /\ cache' = c2
        /\ quietS' = IF accepts THEN ClearQuiet(quietS, p, n) ELSE quietS
        \* p took n back, and the entry it cleared was the close p had read
        /\ resumed' = IF accepts
                      THEN resumed \cup {<<p, n, QuietSerial(p, n)>>}
                      ELSE resumed
        /\ links' = IF up
                    THEN [links EXCEPT ![LinkKey(n, p)] = <<d.kind, serials + 1>>]
                    ELSE links
        \* a link comes with the peer's address: both ends can now hand it on
        /\ known' = IF up
                    THEN [known EXCEPT ![n] = known[n] \cup {p},
                                       ![p] = known[p] \cup {n}]
                    ELSE known
        /\ serials' = IF up THEN serials + 1 ELSE serials
        /\ lateLanded' = (lateLanded \/ (lands /\ stale))
        /\ UNCHANGED <<blocked, owed, told, closeSeen, boot, explicitFailed>>

\* A node explicitly connects to a peer (the adapter's connect_peer, and
\* add_replicator with it). It takes the peer off both of its lists, forgets
\* the cached answer and dials; this is the only lift. The node's own block
\* must not refuse its dial (the ExplicitLifts bug leaves it in place), and the
\* target's quiet list must not refuse the call (the QuietAdmitsInbound bug
\* does). Each attempt is judged on its own: if the target had not blocked this
\* node and the link still did not come up, this attempt failed, and a later
\* success does not undo that record.
ExplicitConnect(n, p) ==
  /\ n # p
  /\ LET b1 == IF ExplicitLifts THEN blocked[n] \ {p} ELSE blocked[n]
         q1 == IF ExplicitLifts THEN ClearQuiet(quietS, n, p) ELSE quietS
         c1 == IF ExplicitLifts THEN Changed(cache, n, p) ELSE cache
         \* n's side of the call: a remembered allow if pinc still holds one,
         \* else a fresh ask on the lists the lift left behind
         qset == {x \in Nodes : \E s \in 1..MaxSerial : <<n, x, s>> \in q1}
         mine == IF <<n, p, "Outbound">> \in c1
                 THEN "allow"
                 ELSE IF RefusedIn(b1, qset, p, "Outbound")
                      THEN "deny"
                      ELSE "allow"
         theirs == Cached(p, n, "Inbound")
         lands == mine = "allow" /\ theirs = "allow"
         accepts == lands /\ IsQuiet(p, n)
         clear == ~(n \in blocked[p])
         up == lands \/ Linked(n, p)
         c2 == WithCache(c1, p, n, "Inbound", theirs)
         c3 == IF accepts THEN Changed(c2, p, n) ELSE c2
     IN /\ quietS' = IF accepts THEN ClearQuiet(q1, p, n) ELSE q1
        \* p took n back by accepting, and/or n took p back with its own lift
        /\ resumed' =
             resumed
             \cup (IF accepts /\ IsQuiet(p, n)
                   THEN {<<p, n, QuietSerial(p, n)>>} ELSE {})
             \cup (IF ExplicitLifts /\ IsQuiet(n, p)
                   THEN {<<n, p, QuietSerial(n, p)>>} ELSE {})
        /\ blocked' = [blocked EXCEPT ![n] = b1]
        /\ cache' = c3
        /\ links' = IF lands /\ ~Linked(n, p) /\ serials < MaxSerial
                    THEN [links EXCEPT ![LinkKey(n, p)] = <<"explicit", serials + 1>>]
                    ELSE links
        \* the dial's own address is known to both ends from then on
        /\ known' = IF lands /\ ~Linked(n, p)
                    THEN [known EXCEPT ![n] = known[n] \cup {p},
                                       ![p] = known[p] \cup {n}]
                    ELSE known
        /\ serials' = IF lands /\ ~Linked(n, p) /\ serials < MaxSerial
                      THEN serials + 1
                      ELSE serials
        /\ explicitFailed' = (explicitFailed \/ (clear /\ ~up))
        /\ UNCHANGED <<owed, told, closeSeen, boot, pending, lateLanded>>

\* One node takes one step.
Next ==
  \/ \E n \in Active, p \in Nodes : Disconnect(n, p)
  \/ \E n \in Active, p \in Nodes : LinkLost(n, p)
  \/ \E t \in Active, q \in Nodes, s \in 1..MaxSerial : HandleClose(t, q, s)
  \/ \E n \in Active : Restart(n)
  \/ \E n, m, q \in Nodes : Exchange(n, m, q)
  \/ \E n \in Active, p \in Nodes, kind \in DialKinds : DecideDial(n, p, kind)
  \/ LandDial
  \/ \E n \in Active, p \in Nodes : ExplicitConnect(n, p)

\* Start in Init, then take steps of Next.
Spec == Init /\ [][Next]_vars

\* While either side has the other blocked, no link between them is up.
INV_BlockedNeverLinked ==
  \A a, b \in Nodes :
    a # b /\ (b \in blocked[a] \/ a \in blocked[b]) => WhyLinked(a, b) = "down"

\* No node starts a dial that lifts nothing toward a peer on its own blocked or
\* quiet list at that moment: the hook is consulted for every one of them. The
\* record keeps the answer from the moment of the decision, so a hang-up that
\* lands afterwards is not blamed on the decision (and a dial the hook refused
\* never becomes pending at all).
INV_QuietNeverDialsOut == \A d \in pending : ~d.barred

\* A peer enters a list only through its one writer: blocked through
\* DisconnectPeers, quiet through a code-8 close by that peer. A plain drop or a
\* timeout quiets nobody. Both lists are checked against `owed`, which only a
\* hang-up ever fills, so no other event can put a name in either. This is the
\* provenance check: the later invariants test what the lists mean, this one
\* tests where a name can come from.
INV_DropQuietsNothing ==
  \* every block is a hang-up that was really placed
  /\ \A n, p \in Nodes : p \in blocked[n] => <<n, p>> \in owed
  \* every quiet name is a hang-up that was really placed on n
  /\ \A n, p \in Nodes : IsQuiet(n, p) => <<p, n>> \in owed

\* Every explicit connect to a peer that has not blocked this node brings the
\* link up: the peer's quiet list never refuses it, and this node's own block
\* does not refuse its own explicit dial. Counted per attempt, so an earlier
\* success cannot cover a later failure.
INV_ExplicitConnectWins == ~explicitFailed

\* No landing uses a remembered allow that the lists would now refuse: a dial
\* decided before a hang-up never brings the link up across it.
INV_LateDialRefused == ~lateLanded

\* pinc never holds a remembered allow that its node's lists would now refuse:
\* every list change drops the answer. The CacheDropped bug leaves the
\* disconnector holding an Inbound allow for the peer it just hung up on,
\* which is the shape the Rust regression test exercises.
INV_NoStaleCache ==
  \A k \in cache : Verdict(k[1], k[2], k[3]) = "allow"

\* A peer that came back with a newer link is never put back on the quiet list
\* by the old link's close: a quiet name always rests on a close at least as
\* new as the link standing now. The NewerLinkGuard bug re-quiets such a peer,
\* and the record then names a close older than the live link.
INV_StaleCloseNeverRequiets ==
  \A t, q \in Nodes :
    IsQuiet(t, q) => WhyLinked(t, q) = "down" \/ Ser(t, q) <= QuietSerial(t, q)

\* A peer that was hung up on over a live link always learns of it, so it can
\* stop dialing. Read it per pair: p read a close at least as new as every
\* hang-up n placed on it, did not dismiss that close as history, and did not
\* take n back afterwards; then p has n on its quiet list. The CloseCode bug
\* leaves p reading a close that says nothing, so p never learns and keeps
\* dialing.
INV_HangUpTellsPeer ==
  \A t, q \in Nodes, s \in 1..MaxSerial :
    <<t, q, s>> \in told /\ ResumedOf(t, q) < s => IsQuiet(t, q)
=============================================================================
