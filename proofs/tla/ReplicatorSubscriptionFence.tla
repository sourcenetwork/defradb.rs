---- MODULE ReplicatorSubscriptionFence ----
\* Story. A collection subscription a replicator add made must stay exactly
\* while some live replicator record names that collection, and an orphan
\* cleanup must never subscribe a collection nobody asked for. Five paths can
\* break that, and each is fixed by one check:
\*
\*  - an add that applied its live record subscribes its collections one at a
\*    time; a newer removal can apply in between, so the subscription of a
\*    collection the removal took away must not be kept (AddFence);
\*  - a removal's orphan cleanup reads that no live record names a collection
\*    and then unsubscribes it; an add can apply in between, so the
\*    subscription must be restored when the registry, read again after the
\*    unsubscribe, names it (OrphanRecheck);
\*  - that restore puts back only a subscription the unsubscribe took away: an
\*    add that does not auto-subscribe (pinc's, `auto_subscribe = false`) asked
\*    for none, so restoring one it never had subscribes a collection nobody
\*    subscribed (RestoreOnlyRemoved);
\*  - what the unsubscribe took away is the durable subscription it found, not
\*    the transport's report of a removed topic, which is false when the topic
\*    was never joined (RestoreByDesired; Joined is that input);
\*  - a later removal of the add's peer can apply and finish its own cleanup
\*    between the re-read and the restore committing, so the owner is read once
\*    more after the restore and the subscription is taken away again when it
\*    is gone (VerifyRestore).
\*
\* `subscribed` is the durable subscription, the state a restart restores. The
\* add writes its live record before it subscribes, and an add whose record
\* write was superseded does not subscribe at all, so the model orders the two
\* that way. One peer is modelled: whether the undo of a superseded add keeps a
\* subscription another peer's replicator names is checked by
\* `undoing_a_superseded_subscription_keeps_a_topic_another_replicator_names`.
\*
\* Rust: crates/database/p2p/src/sync/coordinator/replicators.rs
\* create_replicator_info_at (the fence after subscribe_collection),
\* unsubscribe_orphaned_collections and release_orphaned_collection (the
\* re-read after unsubscribe_collection, the restore and the read after it);
\* crates/database/p2p/src/access/registry.rs names_collection_at.
EXTENDS Naturals

\* Turn any rule off to reproduce its failure. AutoSubscribe and Joined are
\* inputs: whether the add subscribes the collections it names, and whether the
\* transport had joined the topic of a durable subscription.
CONSTANTS AddFence, OrphanRecheck, RestoreOnlyRemoved, RestoreByDesired,
          VerifyRestore, AutoSubscribe, Joined

\* The one collection the scenario adds and removes.
Collection == "c"

\* Two removals of the peer, each committing at any point.
Removals == {1, 2}

\* disk: the durable record's collections. live: the live registry's
\* collections. liveGen: the newest incarnation the live registry applied.
\* subscribed: the durably subscribed collections. add and rem: where each
\* change is; a removal's `took` is whether its unsubscribe took a
\* subscription away.
VARIABLES disk, diskGen, live, liveGen, subscribed, add, rem

\* Every variable, for stuttering steps.
vars == <<disk, diskGen, live, liveGen, subscribed, add, rem>>

\* A change that has not started.
NotStarted == [phase |-> "idle", gen |-> 0]
RemovalNotStarted == [phase |-> "idle", gen |-> 0, took |-> FALSE]

\* The collection starts neither stored, live, nor subscribed.
Init == /\ disk = {}
        /\ diskGen = 0
        /\ live = {}
        /\ liveGen = 0
        /\ subscribed = {}
        /\ add = NotStarted
        /\ rem = [r \in Removals |-> RemovalNotStarted]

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
\* fence the subscription is kept only while the live registry still names the
\* collection.
AddSubscribe ==
    /\ add.phase = "applied"
    /\ IF ~AutoSubscribe \/ (AddFence /\ Collection \notin live)
       THEN subscribed' = subscribed
       ELSE subscribed' = subscribed \cup {Collection}
    /\ add' = [add EXCEPT !.phase = "done"]
    /\ UNCHANGED <<disk, diskGen, live, liveGen, rem>>

\* A removal commits: the collection leaves the durable record under a new
\* incarnation.
RemovePersist(r) ==
    /\ rem[r].phase = "idle"
    /\ disk' = {}
    /\ diskGen' = diskGen + 1
    /\ rem' = [rem EXCEPT ![r] = [phase |-> "persisted", gen |-> diskGen + 1,
                                  took |-> FALSE]]
    /\ UNCHANGED <<live, liveGen, subscribed, add>>

\* The removal applies its record if the live registry takes it. A removal
\* whose snapshot is stale still owes its orphan check, so it moves on either
\* way.
RemoveApply(r) ==
    /\ rem[r].phase = "persisted"
    /\ IF liveGen <= rem[r].gen
       THEN (/\ live' = {}
             /\ liveGen' = rem[r].gen)
       ELSE (/\ live' = live
             /\ liveGen' = liveGen)
    /\ rem' = [rem EXCEPT ![r].phase = "applied"]
    /\ UNCHANGED <<disk, diskGen, subscribed, add>>

\* The orphan check: a collection a live record names keeps its subscription.
OrphanCheck(r) ==
    /\ rem[r].phase = "applied"
    /\ rem' = [rem EXCEPT ![r].phase =
                 IF Collection \in live THEN "done" ELSE "orphan"]
    /\ UNCHANGED <<disk, diskGen, live, liveGen, subscribed, add>>

\* The cleanup commits the unsubscribe. It took a subscription away when it
\* found one; judged by the transport's report instead, it counts only a topic
\* that was joined.
OrphanUnsubscribe(r) ==
    /\ rem[r].phase = "orphan"
    /\ LET found == Collection \in subscribed
       IN rem' = [rem EXCEPT ![r].phase = "unsubscribed",
                             ![r].took = found /\ (RestoreByDesired \/ Joined)]
    /\ subscribed' = subscribed \ {Collection}
    /\ UNCHANGED <<disk, diskGen, live, liveGen, add>>

\* Read again after that commit, the registry can name the collection because
\* an add applied in between; the subscription the cleanup took away is then
\* restored.
OrphanReread(r) ==
    /\ rem[r].phase = "unsubscribed"
    /\ rem' = [rem EXCEPT ![r].phase =
                 IF /\ OrphanRecheck
                    /\ Collection \in live
                    /\ (rem[r].took \/ ~RestoreOnlyRemoved)
                 THEN "restoring"
                 ELSE "done"]
    /\ UNCHANGED <<disk, diskGen, live, liveGen, subscribed, add>>

\* The restore commits, after any number of other steps.
OrphanRestore(r) ==
    /\ rem[r].phase = "restoring"
    /\ subscribed' = subscribed \cup {Collection}
    /\ rem' = [rem EXCEPT ![r].phase = "restored"]
    /\ UNCHANGED <<disk, diskGen, live, liveGen, add>>

\* The owner is read once more after the restore; when it is gone, the cleanup
\* unsubscribes again.
OrphanVerify(r) ==
    /\ rem[r].phase = "restored"
    /\ rem' = [rem EXCEPT ![r].phase =
                 IF VerifyRestore /\ Collection \notin live
                 THEN "orphan"
                 ELSE "done"]
    /\ UNCHANGED <<disk, diskGen, live, liveGen, subscribed, add>>

\* Any step of any change, in any order.
Next == \/ AddPersist \/ AddApply \/ AddSubscribe
        \/ \E r \in Removals:
              \/ RemovePersist(r) \/ RemoveApply(r) \/ OrphanCheck(r)
              \/ OrphanUnsubscribe(r) \/ OrphanReread(r) \/ OrphanRestore(r)
              \/ OrphanVerify(r)

\* Every reachable interleaving.
Spec == Init /\ [][Next]_vars

\* No change is between its steps.
Quiet == /\ add.phase \in {"idle", "done"}
         /\ \A r \in Removals: rem[r].phase \in {"idle", "done"}

\* At rest, when adds auto-subscribe, the collection is subscribed exactly
\* while a live record names it.
INV_SubscriptionsMatchLive ==
    (Quiet /\ AutoSubscribe) => (Collection \in subscribed <=> Collection \in live)

\* When adds do not auto-subscribe, nothing here asked for the subscription, so
\* there is never one.
INV_NoTopicNobodyAskedFor ==
    ~AutoSubscribe => Collection \notin subscribed

====
