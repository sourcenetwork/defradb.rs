---- MODULE ReplicatorRemovalCleanup ----
\* Story: a full replicator removal and a partial removal both committed, but
\* their live applies can run in either order. Each removal owns the set of
\* collections its durable transaction removed, and the live record its fenced
\* apply displaced. Once both apply, every collection either named must be
\* unsubscribed.
\*
\* The two sets can differ. An add that replaced the peer's collections can have
\* committed on disk and not yet applied live, so the row the full removal
\* deletes names the add's collections while the live record names the old ones
\* (PendingAdd). Or the full removal's stored row cannot be decoded and names
\* nothing (UnreadableRow). Either way the displaced live record is the only
\* trace of what was live, so the cleanup takes both. On pinc the transport
\* applies the update to the registry it shares with the coordinator before the
\* coordinator does, so only the transport's apply displaces the record; the
\* coordinator's own apply of the same update finds nothing.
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
\* Inputs: the full removal's stored row could not be decoded; or an add that
\* replaced the peer's collections committed on disk but has not applied live.
CONSTANTS UnreadableRow, PendingAdd
\* True takes the displaced record from the transport's apply, which displaced
\* it; False from the coordinator's second apply, which displaced nothing.
CONSTANT TransportDisplaced
\* True cleans the displaced record's collections as well as the durable set;
\* False falls back to the displaced record only when the durable set is empty.
CONSTANT CleanupDisplaced
\* The live record, its watermark, the removals applied, and subscriptions.
VARIABLES live, generation, applied, subscriptions
\* Every variable, for stuttering steps.
vars == <<live, generation, applied, subscriptions>>
\* The collections that start live and subscribed.
Collections == {1, 2, 3}
\* The full removal deleted the stored row: every collection, only the pending
\* add's, or, when the row could not be decoded, no set it can name.
FullRemoval == [id |-> 1, gen |-> 1, snapshot |-> {},
                cleanup |-> IF UnreadableRow THEN {}
                            ELSE IF PendingAdd THEN {3}
                            ELSE Collections]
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
           owned == IF CleanupFromDisk \/ r.id = 2 THEN r.cleanup ELSE live
           displaced == IF accepted /\ TransportDisplaced THEN live ELSE {}
           cleaned == IF CleanupDisplaced THEN owned \cup displaced
                      ELSE IF owned = {} THEN displaced ELSE owned
       IN /\ live' = IF accepted THEN r.snapshot ELSE live
          /\ generation' = IF r.gen > generation THEN r.gen ELSE generation
          /\ subscriptions' = subscriptions \ cleaned
\* Either removal may apply next.
Next == \E r \in Pending: Apply(r)
\* Every possible order of the two live applies.
Spec == Init /\ [][Next]_vars
\* Once both removals apply, no collection either named stays subscribed.
INV_OrphansCleaned == applied = {1, 2} => subscriptions = {}
====
