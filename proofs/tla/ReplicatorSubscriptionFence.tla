---- MODULE ReplicatorSubscriptionFence ----
\* Story. A collection topic a replicator add subscribed must stay subscribed
\* exactly while some live replicator record names that collection, and an
\* orphan cleanup must never subscribe a topic nobody asked for. Three paths can
\* break that, and each is fixed by one check:
\*
\*  - an add that applied its live record subscribes its collections one at a
\*    time; a newer removal can apply in between, so the topic of a collection
\*    the removal took away must not be left subscribed (AddFence);
\*  - a removal's orphan cleanup reads that no live record names a collection
\*    and then unsubscribes it; an add can apply in between, so the topic must
\*    be restored when the registry, read again after the unsubscribe, names it
\*    (OrphanRecheck);
\*  - that restore puts back only a topic the unsubscribe removed: an add that
\*    does not auto-subscribe (pinc's, `auto_subscribe = false`) asked for no
\*    topic, so restoring one it never had subscribes a collection nobody
\*    subscribed (RestoreOnlyRemoved).
\*
\* The add writes its live record before it subscribes, and an add whose record
\* write was superseded does not subscribe at all, so the model orders the two
\* that way. The re-check is modelled as the net effect of unsubscribing and
\* then subscribing again, which is what a caller observes at rest.
\*
\* Rust: crates/database/p2p/src/sync/coordinator/replicators.rs
\* create_replicator_info_at (the fence after subscribe_collection) and
\* unsubscribe_orphaned_collections (the re-check after unsubscribe_collection,
\* taken only when it reports a removed topic);
\* crates/database/p2p/src/access/registry.rs names_collection_at.
EXTENDS Naturals

\* Turn any rule off to reproduce its failure. AutoSubscribe is the input:
\* whether the add subscribes the collections it names.
CONSTANTS AddFence, OrphanRecheck, RestoreOnlyRemoved, AutoSubscribe

\* The one collection the scenario adds and removes.
Collection == "c"

\* disk: the durable record's collections. live: the live registry's
\* collections. liveGen: the newest incarnation the live registry applied.
\* subscribed: the collections with a live topic. add and rem: where each
\* change is.
VARIABLES disk, diskGen, live, liveGen, subscribed, add, rem

\* Every variable, for stuttering steps.
vars == <<disk, diskGen, live, liveGen, subscribed, add, rem>>

\* A change that has not started.
NotStarted == [phase |-> "idle", gen |-> 0]

\* The collection starts neither stored, live, nor subscribed.
Init == /\ disk = {}
        /\ diskGen = 0
        /\ live = {}
        /\ liveGen = 0
        /\ subscribed = {}
        /\ add = NotStarted
        /\ rem = NotStarted

\* The add commits: the durable record gains the collection under a new
\* incarnation.
AddPersist ==
    /\ add.phase = "idle"
    /\ disk' = {Collection}
    /\ diskGen' = diskGen + 1
    /\ add' = [phase |-> "persisted", gen |-> diskGen + 1]
    /\ UNCHANGED <<live, liveGen, subscribed, rem>>

\* The add applies its record if the live registry takes a snapshot this new;
\* a superseded add is done and subscribes nothing.
AddApply ==
    /\ add.phase = "persisted"
    /\ IF liveGen <= add.gen
       THEN (/\ live' = {Collection}
             /\ liveGen' = add.gen
             /\ add' = [add EXCEPT !.phase = "applied"])
       ELSE (/\ live' = live
             /\ liveGen' = liveGen
             /\ add' = [add EXCEPT !.phase = "done"])
    /\ UNCHANGED <<disk, diskGen, subscribed, rem>>

\* The add subscribes the collection after applying its record, when it
\* auto-subscribes. A newer removal can have applied in between, so with the
\* fence the topic is kept only while the live registry still names the
\* collection.
AddSubscribe ==
    /\ add.phase = "applied"
    /\ IF ~AutoSubscribe \/ (AddFence /\ Collection \notin live)
       THEN subscribed' = subscribed
       ELSE subscribed' = subscribed \cup {Collection}
    /\ add' = [add EXCEPT !.phase = "done"]
    /\ UNCHANGED <<disk, diskGen, live, liveGen, rem>>

\* The removal commits: the collection leaves the durable record under a new
\* incarnation.
RemovePersist ==
    /\ rem.phase = "idle"
    /\ disk' = {}
    /\ diskGen' = diskGen + 1
    /\ rem' = [phase |-> "persisted", gen |-> diskGen + 1]
    /\ UNCHANGED <<live, liveGen, subscribed, add>>

\* The removal applies its record if the live registry takes it. A removal
\* whose snapshot is stale still owes its orphan check, so it moves on either
\* way.
RemoveApply ==
    /\ rem.phase = "persisted"
    /\ IF liveGen <= rem.gen
       THEN (/\ live' = {}
             /\ liveGen' = rem.gen)
       ELSE (/\ live' = live
             /\ liveGen' = liveGen)
    /\ rem' = [rem EXCEPT !.phase = "applied"]
    /\ UNCHANGED <<disk, diskGen, subscribed, add>>

\* The orphan check reads that no live record names the collection.
OrphanCheck ==
    /\ rem.phase = "applied"
    /\ Collection \notin live
    /\ rem' = [rem EXCEPT !.phase = "checked"]
    /\ UNCHANGED <<disk, diskGen, live, liveGen, subscribed, add>>

\* The orphan cleanup commits the unsubscribe. Read again after that commit,
\* the registry can name the collection because an add applied in between; with
\* the re-check the topic is then restored, but only one the unsubscribe
\* removed.
OrphanCommit ==
    /\ rem.phase = "checked"
    /\ LET removed == Collection \in subscribed
       IN subscribed' = (subscribed \ {Collection})
                          \cup (IF /\ OrphanRecheck
                                   /\ Collection \in live
                                   /\ (removed \/ ~RestoreOnlyRemoved)
                                THEN {Collection}
                                ELSE {})
    /\ rem' = [rem EXCEPT !.phase = "done"]
    /\ UNCHANGED <<disk, diskGen, live, liveGen, add>>

\* Any step of either change, in any order.
Next == \/ AddPersist \/ AddApply \/ AddSubscribe
        \/ RemovePersist \/ RemoveApply \/ OrphanCheck \/ OrphanCommit

\* Every reachable interleaving.
Spec == Init /\ [][Next]_vars

\* Neither change is between its steps.
Quiet == add.phase \in {"idle", "done"} /\ rem.phase \in {"idle", "done"}

\* At rest, when adds auto-subscribe, the topic is subscribed exactly while a
\* live record names it.
INV_SubscriptionsMatchLive ==
    (Quiet /\ AutoSubscribe) => (Collection \in subscribed <=> Collection \in live)

\* When adds do not auto-subscribe, nothing here asked for the topic, so it is
\* never subscribed.
INV_NoTopicNobodyAskedFor ==
    ~AutoSubscribe => Collection \notin subscribed

====
