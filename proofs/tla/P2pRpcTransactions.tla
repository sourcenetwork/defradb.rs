---- MODULE P2pRpcTransactions ----
\* The story. Transactions opened over P2P live on the target node beside the
\* transactions its own clients open. Transaction IDs can be guessed, so an ID
\* proves nothing: each transaction remembers who opened it, and anyone else is
\* told it does not exist. A node embedded in an application may leave its own
\* callers to that application: they are then one party, and still apart from
\* every peer (Embedder). Remote callers can come and go, and can make up any
\* number of identities, so the node also counts the transactions each peer has
\* open, refuses more than a peer's share or than all remote callers together
\* may have, and ends the ones nobody uses. The count is a lease taken before
\* the transaction opens and given back when it ends.
\*
\* What can happen: local clients and peers, with and without an identity,
\* begin, use and finish transactions; opening one can fail; a commit can put
\* its transaction back because it needs something first (an owner to register);
\* a peer can vanish and leave its transaction open.
\*
\* What must never happen:
\*   - someone uses, commits, discards or abandons a transaction another party opened, even under the same
\*     identity from the other side (local or remote), or as another anonymous
\*     peer;
\*   - a peer has more open than its share, however many identities it makes;
\*   - remote callers together have more open than the total;
\*   - the count says something else than what is open: a lease lost by a
\*     failed begin, or given back while its transaction lives on;
\*   - the sweep for peers ends a transaction of the node's own clients: how long
\*     those may idle is the HTTP server's setting, or their application's choice;
\*   - a peer that disconnects ends a transaction someone can still reach: one
\*     that belongs to an identity, or to another peer;
\*   - a transaction a peer left behind stays open forever.
\*
\* Models
\*   crates/database/db/src/txn/registry/caller.rs Caller::of (Key);
\*   crates/database/db/src/txn/registry/peers.rs PeerTransactions::lease (Room
\*     and the lease in Begin) and PeerLease, which the transaction itself
\*     holds (OwnedTxn::holding), so it goes back when that is dropped;
\*   crates/database/db/src/txn/owner/mod.rs Owners::begin (Begin, Opened,
\*     OpenFailed) with Unclaimed (OpenFailed, for a caller that left),
\*     Owners::run (Use), Owners::finish_unless (TakeOut, End, and PutBack for
\*     Ending::Kept), Owners::abandon (Abandon) and Owners::abandon_all_of
\*     (Disconnect);
\*   crates/database/db/src/txn/registry/cleanup.rs
\*     start_peer_transaction_cleanup (Sweep and Disconnect).
EXTENDS Naturals, FiniteSets

CONSTANTS
  Embedder,  \* TRUE when an application answers for all local callers (TxnOwnership::Embedder)
  Ids,       \* the transaction IDs of this run
  PeerCap,   \* the most open transactions one peer may have
  TotalCap,  \* the most open transactions all peers together may have
  Bug        \* "None" for the design; otherwise the one guard a RED config breaks

\* Each RED value plants one bug:
\*   IdentityOnly  a transaction belongs to an identity, local or remote alike
\*   AnonShared    all callers without an identity are one party
\*   CapByIdentity the share is counted per identity instead of per peer
\*   NoTotal       nothing bounds all peers together
\*   LeakOnFail    a begin that fails keeps its lease
\*   FreeOnPutBack a transaction put back loses its lease
\*   OpenFinish    a commit, a discard or an abandon does not ask who opened it
\*   OpenToAll     an application's node keeps no owner, not even for peers
\*   SweepsLocal   the sweep ends local transactions too
\*   NoSweep       remote transactions are never ended for being idle
\*   DropsNamed    a disconnect ends all a peer opened, also under an identity
ASSUME Bug \in {"None", "IdentityOnly", "AnonShared", "CapByIdentity", "NoTotal",
                "LeakOnFail", "FreeOnPutBack", "OpenFinish", "NoSweep",
                "OpenToAll", "SweepsLocal", "DropsNamed"}

\* A caller: which side it is on, its peer ("-" for a local one), its identity ("none" without a token).
Caller(side, peer, id) == [side |-> side, peer |-> peer, id |-> id]
\* A local client with an identity (on an application's node, one with none too);
\* a peer with that identity; that peer again with an identity it made up, and
\* with none; a second peer with the first identity; a third with none.
Callers == {Caller("local", "-", "alice"), Caller("remote", "p1", "alice"),
            Caller("remote", "p1", "made-up"), Caller("remote", "p1", "none"),
            Caller("remote", "p2", "alice"), Caller("remote", "p3", "none")}
           \cup (IF Embedder THEN {Caller("local", "-", "none")} ELSE {})
\* No caller: the transaction was never begun.
Nobody == Caller("none", "none", "none")

VARIABLES
  phase,   \* each transaction: "none", "opening", "open", "ending" (taken
           \* out to finish), "kept" (put back, to be ended only), "done" or
           \* "swept" (ended for being idle)
  opener,  \* who began each transaction, or Nobody
  lease,   \* whether each transaction counts against the caps
  usedBy,  \* the callers that used or ended each transaction
  putBack  \* whether each transaction was already put back once

\* All of them, for steps that change nothing.
vars == <<phase, opener, lease, usedBy, putBack>>

\* Nothing is open.
Init ==
  /\ phase = [t \in Ids |-> "none"]     \* no transaction yet
  /\ opener = [t \in Ids |-> Nobody]    \* begun by no one
  /\ lease = [t \in Ids |-> FALSE]      \* nothing counted
  /\ usedBy = [t \in Ids |-> {}]        \* used by no one
  /\ putBack = [t \in Ids |-> FALSE]    \* none put back

\* The transactions alive now, being opened and being finished included.
Live(t) == phase[t] \in {"opening", "open", "ending", "kept"}

\* The key a transaction is kept under: the side, and the identity, or the peer
\* for a caller that has none.
\* Every local caller of an application's node has the application's key.
Key(c) ==
  IF Bug = "OpenToAll" /\ Embedder THEN <<"any">>                              \* RED: one key for everybody
  ELSE IF Embedder /\ c.side = "local" THEN <<"local", "application">> ELSE    \* the application
  IF Bug = "IdentityOnly" THEN <<c.id, IF c.id = "none" THEN c.peer ELSE "-">>  \* RED: the side is forgotten
  ELSE IF c.id # "none" THEN <<c.side, "id", c.id>>                             \* its identity
  ELSE IF Bug = "AnonShared" THEN <<c.side, "peer", "any">>                     \* RED: one key for all
  ELSE <<c.side, "peer", c.peer>>                                               \* its peer

\* The leases counted against caller c's share.
Share(c) == {t \in Ids : lease[t] /\ IF Bug = "CapByIdentity"
                                       THEN Key(opener[t]) = Key(c)   \* RED: a new identity, a new share
                                       ELSE opener[t].peer = c.peer}  \* the peer's

\* Whether a remote caller has room for one more.
Room(c) == /\ Cardinality(Share(c)) < PeerCap                               \* in its share
           /\ (Bug = "NoTotal" \/ Cardinality({t \in Ids : lease[t]}) < TotalCap)  \* and in the total

\* A caller begins a transaction. A remote one takes a lease first, and without room it is refused.
Begin(c, t) ==
  /\ phase[t] = "none"                                   \* a fresh ID
  /\ (c.side = "local" \/ Room(c))                       \* local callers are not counted
  /\ phase' = [phase EXCEPT ![t] = "opening"]            \* opening it
  /\ opener' = [opener EXCEPT ![t] = c]                  \* remember who
  /\ lease' = [lease EXCEPT ![t] = c.side = "remote"]    \* counted from here
  /\ UNCHANGED <<usedBy, putBack>>

\* The transaction opened.
Opened(t) ==
  /\ phase[t] = "opening"                                \* it was opening
  /\ phase' = [phase EXCEPT ![t] = "open"]               \* now usable
  /\ UNCHANGED <<opener, lease, usedBy, putBack>>

\* It could not be opened, or whoever asked is gone and never learns its ID, so
\* nobody could ever end it: nothing lives, and the lease goes back.
OpenFailed(t) ==
  /\ phase[t] = "opening"                                \* it was opening
  /\ phase' = [phase EXCEPT ![t] = "done"]               \* it never existed
  /\ lease' = [lease EXCEPT ![t] = (Bug = "LeakOnFail" /\ @)]  \* given back (RED: kept)
  /\ UNCHANGED <<opener, usedBy, putBack>>

\* A caller names a transaction in a request: it gets through only with the opener's key.
Use(c, t) ==
  /\ phase[t] = "open" /\ Key(c) = Key(opener[t])        \* open, and its own
  /\ usedBy' = [usedBy EXCEPT ![t] = @ \cup {c}]         \* it got through
  /\ UNCHANGED <<phase, opener, lease, putBack>>

\* Whether a caller may end a transaction: only its opener (RED OpenFinish: anyone).
MayEnd(c, t) == phase[t] \in {"open", "kept"} /\ (Key(c) = Key(opener[t]) \/ Bug = "OpenFinish")

\* The owner commits or discards: the transaction is taken out to be finished.
TakeOut(c, t) ==
  /\ MayEnd(c, t)                                        \* its own
  /\ phase' = [phase EXCEPT ![t] = "ending"]             \* nobody else reaches it now
  /\ usedBy' = [usedBy EXCEPT ![t] = @ \cup {c}]         \* it got through
  /\ UNCHANGED <<opener, lease, putBack>>

\* The owner's request is dropped half-way, and lets go of the transaction.
Abandon(c, t) ==
  /\ MayEnd(c, t)                                        \* its own
  /\ phase' = [phase EXCEPT ![t] = "done"]               \* over
  /\ lease' = [lease EXCEPT ![t] = FALSE]                \* no longer counted
  /\ usedBy' = [usedBy EXCEPT ![t] = @ \cup {c}]         \* it got through
  /\ UNCHANGED <<opener, putBack>>

\* It finished: the lease goes back.
End(t) ==
  /\ phase[t] = "ending"                                 \* it was finishing
  /\ phase' = [phase EXCEPT ![t] = "done"]               \* over
  /\ lease' = [lease EXCEPT ![t] = FALSE]                \* no longer counted
  /\ UNCHANGED <<opener, usedBy, putBack>>

\* The commit needs something first, so the same transaction is put back,
\* to be ended and nothing else. It lives on, so its lease goes with it.
PutBack(t) ==
  /\ phase[t] = "ending" /\ ~putBack[t]                  \* finishing, and only once here
  /\ phase' = [phase EXCEPT ![t] = "kept"]               \* alive, waiting to be ended
  /\ putBack' = [putBack EXCEPT ![t] = TRUE]             \* remember it
  /\ lease' = [lease EXCEPT ![t] = (Bug # "FreeOnPutBack" /\ @)]  \* still counted (RED: not)
  /\ UNCHANGED <<opener, usedBy>>

\* The sweep ends a remote transaction nobody uses. It runs on every node with
\* P2P; what a local client opened is its own business.
Sweep(t) ==
  /\ Bug # "NoSweep"                                     \* RED: no sweep
  /\ phase[t] \in {"open", "kept"}                      \* alive
  /\ (opener[t].side = "remote" \/ Bug = "SweepsLocal")  \* and a peer's (RED: not asked)
  /\ phase' = [phase EXCEPT ![t] = "swept"]              \* ended
  /\ lease' = [lease EXCEPT ![t] = FALSE]                \* no longer counted
  /\ UNCHANGED <<opener, usedBy, putBack>>

\* The transactions a peer's disconnect ends: those it opened without an
\* identity, which nobody else can reach (RED DropsNamed: all it opened).
LeftBy(p) == {t \in Ids : /\ phase[t] \in {"open", "kept"}                          \* alive, and nobody is finishing it
                         /\ opener[t].side = "remote" /\ opener[t].peer = p        \* begun by the peer
                         /\ (opener[t].id = "none" \/ Bug = "DropsNamed")}         \* without an identity

\* A peer has no connection left. It is as if the peer itself, without an
\* identity, let go of each transaction, so that is what is written down.
Disconnect(p) ==
  /\ LeftBy(p) # {}                                                               \* it left something behind
  /\ phase' = [t \in Ids |-> IF t \in LeftBy(p) THEN "done" ELSE phase[t]]        \* each is over
  /\ lease' = [t \in Ids |-> lease[t] /\ t \notin LeftBy(p)]                      \* and no longer counted
  /\ usedBy' = [t \in Ids |-> IF t \in LeftBy(p)
                              THEN usedBy[t] \cup {Caller("remote", p, "none")}   \* ended by the peer
                              ELSE usedBy[t]]                                     \* the others are untouched
  /\ UNCHANGED <<opener, putBack>>

\* Any one step.
Next == \/ \E p \in {"p1", "p2", "p3"} : Disconnect(p)
        \/ \E t \in Ids : \/ Opened(t) \/ OpenFailed(t) \/ End(t) \/ PutBack(t) \/ Sweep(t)
                          \/ \E c \in Callers : Begin(c, t) \/ Use(c, t) \/ TakeOut(c, t) \/ Abandon(c, t)

\* The node's own steps happen in the end: an opening ends, a finish ends, and the sweep comes round.
Fair == \A t \in Ids : /\ WF_vars(Opened(t) \/ OpenFailed(t))   \* opening does not hang
                       /\ WF_vars(End(t))                       \* finishing does not hang
                       /\ SF_vars(Sweep(t))                     \* the sweep keeps coming
\* The whole behaviour.
Spec == Init /\ [][Next]_vars /\ Fair

\* Every variable holds a value of its kind.
INV_TypeOK ==
  /\ phase \in [Ids -> {"none", "opening", "open", "ending", "kept", "done", "swept"}]  \* a known phase
  /\ opener \in [Ids -> Callers \cup {Nobody}]                         \* a known caller
  /\ lease \in [Ids -> BOOLEAN]                                        \* counted or not
  /\ usedBy \in [Ids -> SUBSET Callers]                                \* some callers
  /\ putBack \in [Ids -> BOOLEAN]                                      \* put back or not

\* Whether two callers are one party: on the same side, with the same identity,
\* or, when neither has one, the same peer. All local callers of an application's
\* node are one party.
SameParty(a, b) == /\ a.side = b.side                                  \* both local or both remote
                   /\ \/ Embedder /\ a.side = "local"                  \* the application
                      \/ /\ a.id = b.id                                \* one identity
                         /\ (a.id = "none" => a.peer = b.peer)         \* or one peer

\* A transaction is used and ended only by the party that opened it.
INV_OnlyItsParty == \A t \in Ids : \A c \in usedBy[t] : SameParty(c, opener[t])

\* The live transactions of one peer.
OfPeer(p) == {t \in Ids : Live(t) /\ opener[t].side = "remote" /\ opener[t].peer = p}

\* No peer has more open than its share, whatever identities it uses.
INV_PeerCap == \A p \in {"p1", "p2", "p3"} : Cardinality(OfPeer(p)) <= PeerCap

\* All peers together stay within the total.
INV_TotalCap == Cardinality({t \in Ids : Live(t) /\ opener[t].side = "remote"}) <= TotalCap

\* What is counted is exactly what peers have open: no lease lost, none given back early.
INV_LeaseExact == \A t \in Ids : lease[t] = (Live(t) /\ opener[t].side = "remote")

\* Only a peer's transaction is ever ended for being idle.
INV_SweepsOnlyPeers == \A t \in Ids : phase[t] = "swept" => opener[t].side = "remote"

\* A transaction a peer opened ends, even if the peer never comes back.
PROP_RemoteEnds == \A t \in Ids : (phase[t] \in {"open", "kept"} /\ opener[t].side = "remote") ~> (phase[t] \in {"done", "swept"})
====
