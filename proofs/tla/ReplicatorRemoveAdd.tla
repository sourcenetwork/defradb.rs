--------------------- MODULE ReplicatorRemoveAdd ---------------------
\* Story. One administrator removes a collection from a replicator while
\* another adds the same replicator back. The remove has two visible steps:
\* it changes durable state and later applies a live snapshot. The add can
\* commit between those steps.
\*
\* Never: an add that commits while a removal is still applying is erased
\* from the durable record, or the live record keeps an older outcome after
\* the newer transaction has applied.
\*
\* Rust: crates/surfaces/p2p-adapter/src/libp2p.rs, iroh.rs and pinc.rs
\* remove_replicator/add_replicator; crates/engine/storage/src/stores/
\* peerstore.rs RemoveReplicatorAttempt; crates/database/p2p/src/bitswap/
\* registry.rs ReplicatorRegistry::set_replicator_info_at/remove_peer_at.
EXTENDS Naturals

\* RemovalMode = "memory_first" is main before #3599. "disk_first" commits the
\* durable removal before applying any live snapshot.
\* ApplyMode = "fenced" requires the live snapshot's generation to be at least
\* the generation already applied. "unfenced" applies it regardless.
CONSTANTS RemovalMode, ApplyMode

\* The one collection the administrator races to remove and add.
Collection == "c"

\* The durable record, live record, their applied generations, and the
\* removal that is still between its two steps.
VARIABLES disk, live, diskGen, liveGen, removal, addAfterRemoveStart, addApplied

\* Every variable, for stuttering steps.
vars == <<disk, live, diskGen, liveGen, removal, addAfterRemoveStart, addApplied>>

\* A removal not in progress.
Idle == [phase |-> "idle", gen |-> 0, result |-> {}]

\* Initially the replicator is on disk and live, and no call is in flight.
Init == /\ disk = {Collection}
        /\ live = {Collection}
        /\ diskGen = 0
        /\ liveGen = 0
        /\ removal = Idle
        /\ addAfterRemoveStart = FALSE
        /\ addApplied = TRUE

\* The old code changes live state first and leaves disk for a later step.
RemoveStartMemoryFirst ==
    /\ RemovalMode = "memory_first"
    /\ removal.phase = "idle"
    /\ ~addAfterRemoveStart
    /\ live = {Collection}
    /\ removal' = [phase |-> "apply", gen |-> liveGen, result |-> {}]
    /\ live' = {}
    /\ UNCHANGED <<disk, diskGen, liveGen, addAfterRemoveStart, addApplied>>

\* The fixed code commits the durable removal first, then later applies the
\* exact record that transaction returned.
RemoveStartDiskFirst ==
    /\ RemovalMode = "disk_first"
    /\ removal.phase = "idle"
    /\ ~addAfterRemoveStart
    /\ Collection \in disk
    /\ diskGen' = diskGen + 1
    /\ disk' = disk \ {Collection}
    /\ removal' = [phase |-> "apply", gen |-> diskGen', result |-> {}]
    /\ UNCHANGED <<live, liveGen, addAfterRemoveStart, addApplied>>

\* The add transaction writes the durable record. If the removal has begun,
\* remember that this add must survive the removal's later live apply.
AddPersist ==
    /\ removal.phase # "idle"
    /\ ~addAfterRemoveStart
    /\ diskGen' = diskGen + 1
    /\ disk' = disk \cup {Collection}
    /\ addAfterRemoveStart' = TRUE
    /\ addApplied' = FALSE
    /\ UNCHANGED <<live, liveGen, removal>>

\* The add applies the exact record its transaction wrote.
AddApply ==
    /\ diskGen > liveGen
    /\ (ApplyMode = "unfenced" \/ diskGen >= liveGen)
    /\ live' = disk
    /\ liveGen' = diskGen
    /\ addApplied' = TRUE
    /\ UNCHANGED <<disk, diskGen, removal, addAfterRemoveStart>>

\* The removal's second step. In the old code it overwrites disk after the
\* add. In the fixed code it only applies the snapshot its earlier durable
\* transaction returned, and the generation gate rejects that stale snapshot.
RemoveApply ==
    /\ removal.phase = "apply"
    /\ LET fenced == ApplyMode = "fenced" /\ removal.gen < liveGen
       IN /\ live' = IF fenced THEN live ELSE removal.result
          /\ liveGen' = IF fenced THEN liveGen ELSE removal.gen
          /\ disk' = IF RemovalMode = "memory_first"
                     THEN disk \ {Collection}
                     ELSE disk
          /\ diskGen' = diskGen
          /\ removal' = Idle
          /\ UNCHANGED <<addAfterRemoveStart, addApplied>>

\* Either the removal's start in the mode under test, an add, or the
\* removal's later application.
Next == \/ RemoveStartMemoryFirst
        \/ RemoveStartDiskFirst \/ AddPersist \/ AddApply \/ RemoveApply

\* Every reachable interleaving.
Spec == Init /\ [][Next]_vars

\* An add that committed while the removal was between its two steps remains
\* on disk.
INV_AddStaysOnDisk == addAfterRemoveStart => Collection \in disk

\* Once no operation is pending, live and disk hold the same record.
INV_MemoryMatchesDisk == removal.phase = "idle" /\ addApplied => live = disk
=============================================================================
