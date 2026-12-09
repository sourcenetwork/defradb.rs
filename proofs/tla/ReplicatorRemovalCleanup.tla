---- MODULE ReplicatorRemovalCleanup ----
\* Story: a full replicator removal and a partial removal both committed, but
\* their live applies can run in either order. Each removal owns the set of
\* collections its durable transaction removed. Once both apply, every owned
\* collection must be unsubscribed.
\*
\* Rust: crates/engine/storage/src/stores/peerstore.rs RemoveReplicatorAttempt;
\* crates/surfaces/p2p-adapter/src/pinc.rs remove_replicator; and
\* crates/database/p2p/src/sync/coordinator/replicators.rs
\* replace_replicator_info_at and unsubscribe_orphaned_collections.
EXTENDS Naturals
\* True uses the durable removal's collection set; False guesses from live state.
CONSTANT CleanupFromDisk
\* The live record, its watermark, the removals applied, and subscriptions.
VARIABLES live, generation, applied, subscriptions
\* Every variable, for stuttering steps.
vars == <<live, generation, applied, subscriptions>>
\* The collections that start live and subscribed.
Collections == {1, 2, 3}
\* The full removal deleted every collection and carries that exact set.
FullRemoval == [id |-> 1, gen |-> 1, snapshot |-> {}, cleanup |-> Collections]
\* The partial removal committed after the full removal and reused its generation.
PartialRemoval == [id |-> 2, gen |-> 1, snapshot |-> {}, cleanup |-> {2}]
\* The two committed removals whose live applies are pending.
Pending == {FullRemoval, PartialRemoval}
\* Initially all collections are live, subscribed, and none has applied.
Init == /\ live = Collections
        /\ generation = 0
        /\ applied = {}
        /\ subscriptions = Collections
\* Apply one pending removal in either order.
Apply(r) ==
    /\ r.id \notin applied
    /\ applied' = applied \cup {r.id}
    /\ LET accepted == r.gen >= generation
       IN /\ live' = IF accepted THEN r.snapshot ELSE live
          /\ generation' = IF r.gen > generation THEN r.gen ELSE generation
          /\ subscriptions' = subscriptions \
               (IF CleanupFromDisk \/ r.id = 2 THEN r.cleanup ELSE live)
\* Either removal may apply next.
Next == \E r \in Pending: Apply(r)
\* Every possible order of the two live applies.
Spec == Init /\ [][Next]_vars
\* Once both removals apply, no collection removed by either stays subscribed.
INV_OrphansCleaned == applied = {1, 2} => subscriptions = {}
====
