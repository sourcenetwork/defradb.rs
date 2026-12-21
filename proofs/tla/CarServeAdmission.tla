---- MODULE CarServeAdmission ----
\* The story. A node serves CAR files to peers that are catching up on its
\* history. Serving is expensive, so only `Capacity` serves run at once: that
\* is the serve lane. Peers ask for more than that. A request that finds the
\* lane full does not get turned away at once: it waits in a small waiting
\* room for a short time. When a serve finishes, its slot goes straight to the
\* waiting request whose peer is running the fewest serves, so one hungry peer
\* cannot keep the lane from everyone else. A request whose wait runs out, or
\* that finds the waiting room (or its own peer's share of the room) full, is
\* answered "busy" when a rejection worker is free, or has its stream closed
\* when none is; either way the asking peer moves on to another provider.
\* A wait can run out a moment before the node gets round to answering it. If
\* a serve finishes in that moment, the late request does not get the slot:
\* its peer has already given up on it. The finishing serve clears every late
\* request out of the room first, and only then hands its slot on.
\*
\* The same sender also guards which replicators may receive a protected
\* document. Peer "a" may read the document; peer "b" is a registered
\* replicator whose identity may not. A protected head push and a protected
\* CAR descendant reached through a rooted grant both pass the read gate.
\*
\* Who acts: requests arrive, serves finish (or fail), waits run out.
\* What must never happen: more serves than slots; a slot that is counted but
\* not running, or running but not counted; a free slot beside a waiting
\* request; a waiting room larger than its bound; a "busy" answer to a request
\* that could have waited; a freed slot handed to a peer that already runs
\* more serves than another waiting peer; a freed slot handed to a request
\* whose wait had already run out; a protected head pushed to a non-reading
\* replicator; a protected CAR descendant served to a non-reading replicator.
\* What must happen: every request is eventually served, answered busy, or
\* ended with its stream closed.
\*
\* Rust owners:
\*   crates/database/p2p/src/sync/car_serve_admission.rs  ServeAdmission::offer, release, pop_expired
\*   crates/database/p2p/src/sync/event_dispatcher.rs     run_event_dispatcher, run_event_dispatcher_erased, spawn_serve, ServeSlot::drop, refuse
EXTENDS Naturals, FiniteSets

\* Each guard below is TRUE in the GREEN configuration; a RED configuration
\* turns one off to show the invariant that guard protects.
CONSTANTS
    CheckCapacity,   \* admit at once only while a slot is free
    WaitWhenFull,    \* a request that finds the lane full waits rather than being shed
    BoundRoom,       \* the waiting room and each peer's share of it are bounded
    GrantOnRelease,  \* a finished serve hands its slot to a waiting request
    FairGrant,       \* that slot goes to the peer running the fewest serves
    ReleaseOnFail,   \* a serve that fails (panics, is cancelled) still returns its slot
    SkipLate,        \* a freed slot never goes to a request whose wait has run out
    ClearLate,       \* a finishing serve answers every such request before handing its slot on
    EnforcePushRead, \* a protected head goes only to a replicator that may read it
    EnforceCarRead,  \* a protected CAR descendant goes only to a replicator that may read it
    Capacity,        \* the number of serves the lane runs at once
    ShareDivisor     \* the divisor that gives one peer its waiting-room share

\* The lane and share must have meaningful positive sizes.
ASSUME Capacity > 0 /\ ShareDivisor > 0

\* Two peers; request 1 summarizes the serves already running in the full lane.
\* Peer "a" sends four new requests, peer "b" sends one.
Peers == {"a", "b"}
\* Peer "a" may read the protected document; peer "b" may not.
Reader(p) == p = "a"
\* The requests, numbered.
Requests == 1..6
\* Which peer sent each request.
Owner(r) == IF r \in 1..5 THEN "a" ELSE "b"
\* The waiting room holds as many requests as the lane has slots.
Room == Capacity
\* One peer may fill one `ShareDivisor` of the room, and at least one place.
Share == IF Room \div ShareDivisor > 0 THEN Room \div ShareDivisor ELSE 1

\* st[r]: where request r is. "new" not yet arrived; "waiting" in the room;
\* "active" being served; "served" done; "busy" answered busy; "closed" ended
\* by closing the stream when no rejection worker was free.
\* held[p]: the slots the lane counts against peer p (the Rust `active` map).
\* slots: the slots the lane counts in all (the Rust `active_total`).
\* late: the waiting requests whose wait has run out but which have not been
\* answered yet (in Rust, a waiter whose deadline is at or before now).
\* badShed: some request was shed at once although it could have waited.
\* unfair: some freed slot went to a peer running more serves than another waiting peer.
\* lateGrant: some freed slot went to a request whose wait had run out.
\* pushed: peers that received the protected document's head by push.
\* served: peers that received a protected CAR descendant under a rooted grant.
VARIABLES st, held, slots, late, badShed, unfair, lateGrant, pushed, served
\* All the variables, for stuttering steps.
vars == <<st, held, slots, late, badShed, unfair, lateGrant, pushed, served>>

\* The requests waiting in the room.
WaitingSet == {r \in Requests : st[r] = "waiting"}
\* The waiting requests whose wait has not run out.
LiveSet == WaitingSet \ late
\* The requests of peer p waiting in the room.
WaitingOf(p) == {r \in WaitingSet : Owner(r) = p}
\* Whether a newly arrived request of peer p would fit in the room.
RoomHasSpace(p) == Cardinality(WaitingSet) < Room /\ Cardinality(WaitingOf(p)) < Share

\* Start at the moment the lane is full. Request 1 stands for the serves
\* already running under peer "a"; the other requests have not arrived yet.
Init == /\ st = [r \in Requests |-> IF r = 1 THEN "active" ELSE "new"]
        /\ held = [p \in Peers |-> IF p = "a" THEN Capacity ELSE 0]
        /\ slots = Capacity
        /\ late = {}
        /\ badShed = FALSE
        /\ unfair = FALSE
        /\ lateGrant = FALSE
        /\ pushed = [p \in Peers |-> FALSE]
        /\ served = [p \in Peers |-> FALSE]

\* A request arrives (`ServeAdmission::offer`). With a slot free it is served
\* at once. With the lane full it waits if the room has space for it, and is
\* answered busy or closed otherwise.
Arrive(r) ==
    LET p == Owner(r) IN
    /\ st[r] = "new"
    /\ IF slots < Capacity \/ ~CheckCapacity
       \* A free slot (or, with the guard off, no check at all): serve now.
       THEN /\ st' = [st EXCEPT ![r] = "active"]
            /\ held' = [held EXCEPT ![p] = @ + 1]
            /\ slots' = slots + 1
            /\ UNCHANGED <<late, badShed, unfair, lateGrant, pushed, served>>
       \* The lane is full: wait if the room (and this peer's share) has space.
       ELSE IF WaitWhenFull /\ (RoomHasSpace(p) \/ ~BoundRoom)
            THEN /\ st' = [st EXCEPT ![r] = "waiting"]
                 /\ UNCHANGED <<held, slots, late, badShed, unfair, lateGrant, pushed, served>>
            \* Otherwise shed it; it was a wrong shed if the room had space.
            ELSE \/ /\ st' = [st EXCEPT ![r] = "busy"]
                    /\ badShed' = (badShed \/ RoomHasSpace(p))
                    /\ UNCHANGED <<held, slots, late, unfair, lateGrant, pushed, served>>
                 \/ /\ st' = [st EXCEPT ![r] = "closed"]
                    /\ badShed' = (badShed \/ RoomHasSpace(p))
                    /\ UNCHANGED <<held, slots, late, unfair, lateGrant, pushed, served>>

\* The slots held per peer once peer p has given one back.
Returned(p) == [held EXCEPT ![p] = @ - 1]

\* The late requests a finishing serve answers before it hands its slot on
\* (the `pop_expired` loop inside `ServeAdmission::release`). With ClearLate
\* off they are left in the room.
Cleared == IF ClearLate THEN late ELSE {}

\* Where every request is once serve r has ended as `done` and each cleared
\* late request has been answered as `ends` says (busy, or closed when no
\* rejection worker is free).
Ended(r, done, ends) ==
    [x \in Requests |-> IF x = r THEN done
                        ELSE IF x \in Cleared THEN ends[x]
                        ELSE st[x]]

\* Hand a freed slot to waiting request w (`ServeAdmission::release`). `h` is
\* the per-peer count after the release and `after` is where the requests are
\* once the late ones are cleared. It is unfair if another request still in
\* the room has a peer running fewer serves than w's peer, and a late grant
\* if w's own wait had run out.
Grant(w, h, after) ==
    /\ st' = [after EXCEPT ![w] = "active"]
    /\ held' = [h EXCEPT ![Owner(w)] = @ + 1]
    /\ UNCHANGED slots
    /\ late' = late \ (Cleared \cup {w})
    /\ unfair' = (unfair \/ \E v \in WaitingSet \ Cleared : h[Owner(v)] < h[Owner(w)])
    /\ lateGrant' = (lateGrant \/ w \in late)
    /\ UNCHANGED <<badShed, pushed, served>>

\* Serve r ends and ends as `done`, returning its slot (`ServeSlot::drop`).
\* Every late request is answered first. If requests still wait, the slot
\* goes to one of them: with FairGrant, one whose peer runs the fewest serves;
\* without it, any of them. With SkipLate, never to a late one. Without
\* GrantOnRelease, or with nobody left to take it, the slot is just returned.
ReleaseAndGrant(r, done) ==
    LET p == Owner(r)
        h == Returned(p)
        \* The requests the slot may go to.
        takers == IF SkipLate THEN LiveSet ELSE WaitingSet \ Cleared
    IN
    \E ends \in [Cleared -> {"busy", "closed"}] :
        IF GrantOnRelease /\ takers # {}
        THEN \E w \in takers :
                /\ (FairGrant => \A v \in takers : h[Owner(w)] <= h[Owner(v)])
                /\ Grant(w, h, Ended(r, done, ends))
        ELSE /\ st' = Ended(r, done, ends)
             /\ held' = h
             /\ slots' = slots - 1
             /\ late' = late \ Cleared
             /\ UNCHANGED <<badShed, unfair, lateGrant, pushed, served>>

\* Serve r finishes normally and gives its slot back.
Finish(r) ==
    /\ st[r] = "active"
    /\ ReleaseAndGrant(r, "served")

\* Serve r fails (a panic or a cancellation). The slot guard still runs on
\* drop; with ReleaseOnFail off it is lost and stays counted.
Fail(r) ==
    /\ st[r] = "active"
    /\ IF ReleaseOnFail
       THEN ReleaseAndGrant(r, "served")
       ELSE /\ st' = [st EXCEPT ![r] = "served"]
            /\ UNCHANGED <<held, slots, late, badShed, unfair, lateGrant, pushed, served>>

\* A waiting request's deadline passes. It is still in the room until the
\* node answers it.
Lapse(r) ==
    /\ st[r] = "waiting"
    /\ r \notin late
    /\ late' = late \cup {r}
    /\ UNCHANGED <<st, held, slots, badShed, unfair, lateGrant, pushed, served>>

\* The node answers a request whose wait ran out
\* (`ServeAdmission::pop_expired`): it leaves the room and is answered busy,
\* or its stream closes if no rejection worker is free.
Expire(r) ==
    /\ r \in late
    /\ late' = late \ {r}
    /\ \/ /\ st' = [st EXCEPT ![r] = "busy"]
          /\ UNCHANGED <<held, slots, badShed, unfair, lateGrant, pushed, served>>
       \/ /\ st' = [st EXCEPT ![r] = "closed"]
          /\ UNCHANGED <<held, slots, badShed, unfair, lateGrant, pushed, served>>

\* Announce a protected document's head to replicator p. With EnforcePushRead,
\* only a reader may receive it; a non-reader is withheld.
PushProtected(p) ==
    /\ ~pushed[p]
    /\ (EnforcePushRead => Reader(p))
    /\ pushed' = [pushed EXCEPT ![p] = TRUE]
    /\ UNCHANGED <<st, held, slots, late, badShed, unfair, lateGrant, served>>

\* Serve a protected descendant to replicator p from a rooted CAR grant. With
\* EnforceCarRead, that rooted grant never skips the per-block read decision.
ServeProtected(p) ==
    /\ ~served[p]
    /\ (EnforceCarRead => Reader(p))
    /\ served' = [served EXCEPT ![p] = TRUE]
    /\ UNCHANGED <<st, held, slots, late, badShed, unfair, lateGrant, pushed>>

\* Any one of these steps may happen next.
Next == \/ \E r \in Requests : Arrive(r) \/ Finish(r) \/ Fail(r) \/ Lapse(r) \/ Expire(r)
        \/ \E p \in Peers : PushProtected(p) \/ ServeProtected(p)

\* Serves eventually finish, waits eventually run out and are then answered.
Spec == Init /\ [][Next]_vars
        /\ \A r \in Requests : WF_vars(Finish(r)) /\ WF_vars(Lapse(r)) /\ WF_vars(Expire(r))

\* Every variable holds the kind of value it should.
TypeOK == /\ st \in [Requests -> {"new", "waiting", "active", "served", "busy", "closed"}]
          /\ held \in [Peers -> 0..Capacity]
          /\ slots \in 0..Capacity
          /\ late \subseteq WaitingSet
          /\ badShed \in BOOLEAN
          /\ unfair \in BOOLEAN
          /\ lateGrant \in BOOLEAN
          /\ pushed \in [Peers -> BOOLEAN]
          /\ served \in [Peers -> BOOLEAN]

\* Never more serves counted than the lane has slots.
INV_Capacity == slots <= Capacity

\* The total and per-peer slot counts agree, and request 1 plus the
\* summarized background serves account for the lane. A failed serve that is
\* not released therefore leaves a counted slot with no active request.
INV_SlotsAccounted ==
    /\ held["a"] = (Capacity - 1) + Cardinality({r \in Requests : st[r] = "active" /\ Owner(r) = "a"})
    /\ held["b"] = Cardinality({r \in Requests : st[r] = "active" /\ Owner(r) = "b"})
    /\ slots = held["a"] + held["b"]
    /\ slots = (Capacity - 1) + Cardinality({r \in Requests : st[r] = "active"})

\* A request only waits while every slot is taken.
INV_WorkConserving == WaitingSet # {} => slots = Capacity

\* The waiting room, and each peer's share of it, stays within its bound.
INV_RoomBounded == /\ Cardinality(WaitingSet) <= Room
                   /\ \A p \in Peers : Cardinality(WaitingOf(p)) <= Share

\* No request is shed at once while the room had space for it.
INV_BusyOnlyWhenFull == ~badShed

\* No freed slot goes to a peer running more serves than another waiting peer.
INV_FairGrant == ~unfair

\* No freed slot goes to a request whose wait had already run out.
INV_NoLateGrant == ~lateGrant

\* A protected document's head reaches only a replicator that may read it.
INV_NoProtectedPushToNonReader == \A p \in Peers : pushed[p] => Reader(p)

\* A protected CAR descendant reaches only a replicator that may read it.
INV_NoProtectedCarToNonReader == \A p \in Peers : served[p] => Reader(p)

\* Every request that arrives is eventually served, answered busy, or closed.
LIVE_Answered == \A r \in Requests :
    (st[r] \in {"waiting", "active"}) ~> (st[r] \in {"served", "busy", "closed"})
====
