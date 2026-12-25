---- MODULE ReplicatorRemovalSnapshots ----
\* Story. Two removals commit one after the other. Their live updates may
\* run in either order. The newer snapshot contains both removals. Each
\* removal also owes an orphan check for the collection it requested.
\* A removal's live record can fail to pair with its chunk collections, and
\* then the displaced live entry is removed; the capabilities still follow the
\* collections its row keeps on disk, which are given apart from the record.
\* Rust: crates/database/pinc/src/transport.rs set_replicator_info_at,
\* crates/database/p2p/src/explicit_replay.rs retain_at, and
\* crates/database/p2p/src/sync/coordinator/replicators.rs
\* replace_replicator_info_at and unsubscribe_orphaned_collections, and
\* crates/surfaces/p2p-adapter/src/pinc.rs persisted_removal and
\* remaining_collections.
EXTENDS Naturals

\* Turn off either rule to reproduce its failure.
CONSTANTS FullSnapshot, CheckStale
\* TRUE: capabilities follow the row kept on disk even when its live record
\* could not be paired. FALSE: an unpaired record counts as keeping nothing.
CONSTANT CapsFromDisk
\* The live watermark, applied removals, and current capabilities and subscriptions.
VARIABLES generation, applied, caps, subscriptions, live, lostRetained
\* Every variable, for stuttering steps.
vars == <<generation, applied, caps, subscriptions, live, lostRetained>>
\* Removals 1 and 2 have committed, removing collections 1 and 2 respectively.
\* Neither has applied yet. Collection 3 survives both.
Init == /\ generation = 0
        /\ applied = {}
        /\ caps = {1, 2, 3}
        /\ subscriptions = {1, 2, 3}
        \* Collection 1 may already have lost its live owner while cleanup waits.
        /\ live \in {{1, 2, 3}, {2, 3}}
        \* An accepted unpaired update can unsubscribe retained collection 3.
        /\ lostRetained = FALSE
\* Every snapshot contains collections that its commit left in the record.
Snapshot(g) == {c \in {1, 2, 3}: c > g}
\* What a removal's apply keeps capabilities for: its row's collections, or
\* nothing when its unpaired record stands in for the row.
Kept(g, paired) == IF paired \/ CapsFromDisk THEN Snapshot(g) ELSE {}
\* Apply either pending snapshot, paired or not. A stale apply still checks
\* whether its requested collection has an orphaned subscription.
Apply(g, paired) ==
    /\ g \notin applied
    /\ applied' = applied \cup {g}
    /\ generation' = IF g > generation THEN g ELSE generation
    /\ caps' = IF g < generation THEN caps
               ELSE IF FullSnapshot THEN caps \cap Kept(g, paired)
               ELSE caps \ {g}
    \* Only an accepted update displaces the current live record.
    /\ live' = IF g < generation THEN live ELSE IF paired THEN Snapshot(g) ELSE {}
    \* Cleanup owes both the requested collection and every displaced collection.
    /\ subscriptions' = IF CheckStale \/ g >= generation
                        THEN subscriptions \ (({g} \cup (IF g >= generation THEN live ELSE {})) \ live')
                        ELSE subscriptions
    \* A later paired apply does not resubscribe a retained orphan it previously lost.
    /\ lostRetained' = (lostRetained \/ (g >= generation /\ ~paired /\ 3 \in live))
\* Either removal may apply next.
Next == \E g \in {1, 2}, paired \in BOOLEAN: Apply(g, paired)
\* Every possible order of the live updates.
Spec == Init /\ [][Next]_vars
\* The newest snapshot alone accounts for all removed capabilities.
INV_CapsMatchSnapshot == caps = Snapshot(generation)
\* Removed collections are gone; retained 3 survives unless an unpaired apply removed its owner.
INV_OrphansCleaned == applied = {1, 2} => subscriptions = (IF lostRetained THEN {} ELSE {3})
====
