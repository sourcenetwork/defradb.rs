--------------------- MODULE MergedCompositeGeneration ---------------------
\* A merge commits before a purge but can publish its CID after re-sync.
\* Once re-sync publishes, a late callback must not undo the cache hit.
\* Rust: crates/database/db/src/merge/merge_handler/mod.rs
\* DbMergeHandler::record_merged_composites and composite.rs has_merged_composite.
EXTENDS Integers
\* The mutant replaces the entry without comparing generations.
CONSTANT KeepNewest
\* One CID, its database generation, its cache entry and both writers.
VARIABLES generation, cached, pending
\* Collect the variables for stuttering steps.
vars == <<generation, cached, pending>>
\* The first merge has committed but not published its generation yet.
Init == /\ generation = 0
        /\ cached = -1 \* No entry yet; every generation is nonnegative.
        /\ pending = {0, 2} \* Only the first writer is eligible before purge.
\* Invalidation advances the generation on entry and again at commit.
Purge == /\ generation < 2
         /\ generation' = generation + 1 \* Advance one step.
         /\ UNCHANGED <<cached, pending>> \* Old callbacks still exist.
\* Re-sync after purge can publish before or after the first merge.
Publish(g) == /\ g <= generation \* No future publication.
              /\ pending' = pending \ {g} \* This writer is done.
              /\ cached' = IF KeepNewest /\ cached > g
                           THEN cached \* Keep a newer entry.
                           ELSE g \* Otherwise publish the incoming generation.
              /\ UNCHANGED generation \* Publishing does not invalidate anything.
\* Allow each writer to run once, in either order.
Next == Purge \/ (\E g \in pending : Publish(g))
\* Writers and invalidation steps interleave freely.
Spec == Init /\ [][Next]_vars
\* Once the new writer publishes, its entry must remain a hit.
INV_ResyncHit == (generation = 2 /\ 2 \notin pending) => cached = 2
=============================================================================
