---- MODULE ReplicatorRemovalSnapshots ----
\* Story. Two removals commit one after the other. Their live updates may
\* run in either order. The newer snapshot contains both removals. Each
\* removal also owes an orphan check for the collection it requested.
\* Rust: crates/database/pinc/src/transport.rs set_replicator_info_at,
\* crates/database/p2p/src/explicit_replay.rs retain_at, and
\* crates/database/p2p/src/sync/coordinator/replicators.rs
\* replace_replicator_info_at and unsubscribe_orphaned_collections.
EXTENDS Naturals

\* Turn off either rule to reproduce its failure.
CONSTANTS FullSnapshot, CheckStale
\* The live watermark, applied removals, and current capabilities and subscriptions.
VARIABLES generation, applied, caps, subscriptions
\* Every variable, for stuttering steps.
vars == <<generation, applied, caps, subscriptions>>
\* Removals 1 and 2 have committed, removing collections 1 and 2 respectively.
\* Neither has applied yet. Collection 3 survives both.
Init == /\ generation = 0
        /\ applied = {}
        /\ caps = {1, 2, 3}
        /\ subscriptions = {1, 2, 3}
\* Every snapshot contains collections that its commit left in the record.
Snapshot(g) == {c \in {1, 2, 3}: c > g}
\* Apply either pending snapshot. A stale apply still checks whether its
\* requested collection has an orphaned subscription.
Apply(g) ==
    /\ g \notin applied
    /\ applied' = applied \cup {g}
    /\ generation' = IF g > generation THEN g ELSE generation
    /\ caps' = IF g < generation THEN caps
               ELSE IF FullSnapshot THEN caps \cap Snapshot(g)
               ELSE caps \ {g}
    /\ subscriptions' = IF (CheckStale \/ g >= generation) /\ g \notin Snapshot(generation')
                        THEN subscriptions \ {g}
                        ELSE subscriptions
\* Either removal may apply next.
Next == \E g \in {1, 2}: Apply(g)
\* Every possible order of the live updates.
Spec == Init /\ [][Next]_vars
\* The newest snapshot alone accounts for all removed capabilities.
INV_CapsMatchSnapshot == caps = Snapshot(generation)
\* Once both removals apply, only the retained collection stays subscribed.
INV_OrphansCleaned == applied = {1, 2} => subscriptions = {3}
====
