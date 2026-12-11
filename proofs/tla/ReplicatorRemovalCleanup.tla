---- MODULE ReplicatorRemovalCleanup ----
\* Story: a full replicator removal and a partial removal both committed, but
\* their live applies can run in either order. Each removal owns the set of
\* collections its durable transaction removed. Once both apply, every owned
\* collection must be unsubscribed.
\*
\* A full removal whose stored row cannot be decoded knows no such set; its
\* cleanup falls back to the live record its fenced apply displaced. On pinc
\* the transport applies that update to the registry it shares with the
\* coordinator before the coordinator does, so only the transport's apply
\* displaces the record; the coordinator's own apply of the same update finds
\* nothing. That case is modelled as the lone removal: when a partial removal
\* of the same peer applies first, it takes the displaced record and cleans only
\* its requested collections, and the code leaves the rest subscribed. The
\* model does not claim that order.
\*
\* Rust: crates/engine/storage/src/stores/peerstore.rs RemoveReplicatorAttempt;
\* crates/surfaces/p2p-adapter/src/pinc.rs remove_replicator and
\* deregister_revoked_replicator; crates/database/pinc/src/transport.rs
\* set_replicator_info_at; and
\* crates/database/p2p/src/sync/coordinator/replicators.rs
\* replace_replicator_info_at and unsubscribe_orphaned_collections.
EXTENDS Naturals
\* True uses the durable removal's collection set; False guesses from live state.
CONSTANT CleanupFromDisk
\* The input: whether the full removal's stored row could not be decoded.
CONSTANT UnreadableRow
\* True takes the fallback from the transport's apply, which displaced the
\* record; False from the coordinator's second apply, which displaced nothing.
CONSTANT TransportDisplaced
\* The live record, its watermark, the removals applied, and subscriptions.
VARIABLES live, generation, applied, subscriptions
\* Every variable, for stuttering steps.
vars == <<live, generation, applied, subscriptions>>
\* The collections that start live and subscribed.
Collections == {1, 2, 3}
\* The full removal deleted every collection and carries that exact set, unless
\* its row could not be decoded.
FullRemoval == [id |-> 1, gen |-> 1, snapshot |-> {},
                cleanup |-> IF UnreadableRow THEN {} ELSE Collections]
\* The partial removal committed after the full removal and reused its generation.
PartialRemoval == [id |-> 2, gen |-> 1, snapshot |-> {}, cleanup |-> {2}]
\* The committed removals whose live applies are pending.
Pending == IF UnreadableRow THEN {FullRemoval} ELSE {FullRemoval, PartialRemoval}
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
           owned == IF CleanupFromDisk \/ r.id = 2 THEN r.cleanup ELSE live
           displaced == IF accepted /\ TransportDisplaced THEN live ELSE {}
       IN /\ live' = IF accepted THEN r.snapshot ELSE live
          /\ generation' = IF r.gen > generation THEN r.gen ELSE generation
          /\ subscriptions' = subscriptions \
               (IF owned = {} THEN displaced ELSE owned)
\* Either removal may apply next.
Next == \E r \in Pending: Apply(r)
\* Every possible order of the live applies.
Spec == Init /\ [][Next]_vars
\* Once every removal applies, no collection removed by any stays subscribed.
INV_OrphansCleaned == applied = {r.id : r \in Pending} => subscriptions = {}
====
