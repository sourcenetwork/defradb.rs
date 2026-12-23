--------------------- MODULE ReplicatorRemoveAdd ---------------------
\* Story. Two administrators act on one replicator at the same time: one adds
\* two collections, the other attempts one removal. A retry before a durable
\* commit starts another attempt; this model begins at the attempt that
\* commits and ends when that attempt finishes applying. Each change first
\* commits to the durable record and later updates the live registry that
\* routes pushes. An add caches its replay capabilities before updating the
\* registry. The other change can run completely between commit and apply.
\*
\* Never: an add that commits while a removal is still applying is erased
\* from the durable record; once both changes are done, the live copy differs
\* from the durable record; or a capability survives a removal that took its
\* collection away (or is lost while the collection is live).
\*
\* Rust: crates/surfaces/p2p-adapter/src/pinc.rs add_replicator and
\* remove_replicator; crates/engine/storage/src/stores/peerstore.rs
\* remove_replicator_collections (RemoveReplicatorAttempt);
\* crates/database/p2p/src/access/registry.rs
\* ReplicatorRegistry::set_replicator_info_at and remove_peer_at (with the
\* removed_at watermark); crates/database/p2p/src/explicit_replay.rs
\* ExplicitReplayCapabilityCache::replace_at and retain_at;
\* crates/database/pinc/src/transport.rs set_replicator_info_at.
EXTENDS Naturals

\* RemovalMode = "memory_first" is main before #3599: the removal changes the
\* live copy first and deletes from disk later. "disk_first" commits the
\* durable removal first and later applies the record that commit returned.
\* ApplyMode = "fenced": the live copy takes a snapshot only when it is not
\* older than the newest generation already applied. "unfenced": always.
\* Watermark = "kept": a live copy whose peer a removal deleted remembers that
\* removal's generation. "dropped": it forgets it with the entry.
\* CapFence = "fenced": a removal older than the latest cached add or
\* removal leaves cached capabilities alone. "unfenced": it prunes them
\* even if a newer add or removal already applied.
\* LateAdd = "retain": an add arriving after a newer removal caches just
\* the capabilities still named by that removal. "reject": it caches none.
CONSTANTS RemovalMode, ApplyMode, Watermark, CapFence, LateAdd

\* The requested collection and a second collection a partial removal keeps.
Collection == "c"
Retained == "kept"
Collections == {Collection, Retained}

\* A caller can remove the requested collection alone or both collections.
Targets == {{Collection}, Collections}

\* disk: the durable record's collections; diskGen: the incarnation that
\* wrote it. live: the live copy's collections; liveGen: the newest
\* generation it applied (its watermark).
\* caps: the collections with cached capabilities.
\* capGen: the newest add that supplied capabilities. capRemoval: the
\* newest removal snapshot applied to the cache.
\* add and rem: where each change is, with the generation it committed and the
\* snapshot it will apply. addDuringRemoval: the add committed while the
\* removal was between its two steps.
VARIABLES disk, diskGen, live, liveGen, caps, capGen, capRemoval, add, rem, addDuringRemoval

\* Every variable, for stuttering steps.
vars == <<disk, diskGen, live, liveGen, caps, capGen, capRemoval, add, rem, addDuringRemoval>>

\* A change that has not started: no generation, no snapshot.
NotStarted == [phase |-> "idle", gen |-> 0, snap |-> {}]

\* The replicator starts either absent or present on disk and live alike,
\* with its capability cached exactly when it is present.
Init == /\ disk \in {{}, {Collection}}
        /\ diskGen = 0
        /\ live = disk
        /\ liveGen = 0
        /\ caps = disk
        /\ capGen = 0
        /\ capRemoval = NotStarted
        /\ add = NotStarted
        /\ rem = NotStarted
        /\ addDuringRemoval = FALSE

\* Whether the removal is between its two steps.
RemovalPending == rem.phase \in {"persisted", "live_done"}

\* Whether the live copy takes a snapshot from generation g: always when
\* unfenced, otherwise only when g is not older than its watermark.
LiveAccepts(g) == ApplyMode = "unfenced" \/ liveGen <= g

\* The watermark after applying snapshot s from generation g. A snapshot with
\* no collections deletes the peer: with the watermark kept, the deletion
\* still remembers g; with it dropped, the peer's generation is forgotten (0).
KeptGen(s, g) == IF s = {} /\ Watermark = "dropped" THEN 0 ELSE g

\* The add commits: the durable record gains the collection under a new
\* incarnation, and the add keeps that exact record to apply later.
AddPersist ==
    /\ add.phase = "idle"
    /\ diskGen' = diskGen + 1
    /\ disk' = Collections
    /\ add' = [phase |-> "persisted", gen |-> diskGen + 1, snap |-> Collections]
    /\ addDuringRemoval' = RemovalPending
    /\ UNCHANGED <<live, liveGen, caps, capGen, capRemoval, rem>>

\* The add caches the capabilities it supplied. A newer removal may have
\* already narrowed the record, so only its retained collections get them.
AddCaps ==
    /\ add.phase = "persisted"
    /\ IF LateAdd = "reject" /\ add.gen < capRemoval.gen
       THEN UNCHANGED <<caps, capGen>>
       ELSE /\ caps' = IF add.gen < capRemoval.gen THEN add.snap \cap capRemoval.snap ELSE add.snap
            /\ capGen' = add.gen
    /\ add' = [add EXCEPT !.phase = "capped"]
    /\ UNCHANGED <<disk, diskGen, live, liveGen, capRemoval, rem, addDuringRemoval>>

\* The add applies the snapshot it captured at its commit, if the live copy
\* takes it.
AddApply ==
    /\ add.phase = "capped"
    /\ IF LiveAccepts(add.gen)
       THEN /\ live' = add.snap
            /\ liveGen' = KeptGen(add.snap, add.gen)
       ELSE UNCHANGED <<live, liveGen>>
    /\ add' = [add EXCEPT !.phase = "done"]
    /\ UNCHANGED <<disk, diskGen, caps, capGen, capRemoval, rem, addDuringRemoval>>

\* The old removal: it drops the collection and capability from the live
\* copy first...
RemoveLiveFirst ==
    /\ RemovalMode = "memory_first"
    /\ rem.phase = "idle"
    /\ live' = live \ {Collection}
    /\ caps' = caps \ {Collection}
    /\ rem' = [rem EXCEPT !.phase = "live_done"]
    /\ UNCHANGED <<disk, diskGen, liveGen, capGen, capRemoval, add, addDuringRemoval>>

\* ...and later deletes the collection from whatever disk holds by then.
RemoveDiskLast ==
    /\ RemovalMode = "memory_first"
    /\ rem.phase = "live_done"
    /\ disk' = disk \ {Collection}
    /\ diskGen' = diskGen + 1
    /\ rem' = [rem EXCEPT !.phase = "done"]
    /\ UNCHANGED <<live, liveGen, caps, capGen, capRemoval, add, addDuringRemoval>>

\* The fixed removal commits first. A record it changes takes a new
\* incarnation; one it leaves alone (the collection is already gone) keeps
\* the incarnation it found. It keeps the record it wrote to apply later.
RemovePersist ==
    /\ RemovalMode = "disk_first"
    /\ rem.phase = "idle"
    /\ \E target \in Targets:
           LET remaining == disk \ target
               g == IF remaining # disk THEN diskGen + 1 ELSE diskGen
           IN /\ diskGen' = g
              /\ disk' = remaining
              /\ rem' = [phase |-> "persisted", gen |-> g, snap |-> remaining]
    /\ UNCHANGED <<live, liveGen, caps, capGen, capRemoval, add, addDuringRemoval>>

\* Apply this attempt's committed snapshot to live state and to the
\* cache. Each has its own watermark. Prune against the entire snapshot.
RemoveApply ==
    /\ RemovalMode = "disk_first"
    /\ rem.phase = "persisted"
    /\ IF LiveAccepts(rem.gen)
       THEN /\ live' = rem.snap
            /\ liveGen' = KeptGen(rem.snap, rem.gen)
       ELSE UNCHANGED <<live, liveGen>>
    /\ IF CapFence = "unfenced" \/ (capGen <= rem.gen /\ capRemoval.gen <= rem.gen)
       THEN /\ caps' = caps \cap rem.snap
            /\ capRemoval' = rem
       ELSE UNCHANGED <<caps, capRemoval>>
    /\ rem' = [rem EXCEPT !.phase = "done"]
    /\ UNCHANGED <<disk, diskGen, capGen, add, addDuringRemoval>>

\* Any step of either change, in any order.
Next == \/ AddPersist \/ AddCaps \/ AddApply
        \/ RemoveLiveFirst \/ RemoveDiskLast
        \/ RemovePersist \/ RemoveApply

\* Every reachable interleaving.
Spec == Init /\ [][Next]_vars

\* Neither change is between its two steps.
Quiet == add.phase \in {"idle", "done"} /\ rem.phase \in {"idle", "done"}

\* An add that committed while this attempt was in flight stays on disk
\* through the end of this attempt. A later attempt is outside the model.
INV_AddStaysOnDisk == addDuringRemoval => Collections \subseteq disk

\* Once both changes are done, the live copy holds exactly the durable record.
INV_MemoryMatchesDisk == Quiet => live = disk

\* Once both changes are done, the capability is cached exactly when its
\* collection is live.
INV_CapsFollowLive == Quiet => caps = live
=============================================================================
