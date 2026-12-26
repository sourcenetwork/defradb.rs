--------------------- MODULE MergedCompositeGeneration ---------------------
\* A node remembers which blocks it merged, in a cache kept in memory.
\* Each entry records the generation of stored state the merge began in.
\* A purge or a truncate deletes stored state, so it advances the generation.
\* Its caller may then sync the same blocks from a peer again.
\* What must never happen: a merge from before the purge leaves an entry that
\* hides the block from the re-sync, or the re-sync's own entry stops counting.
\* One model covers both caches: documents (purge and truncate) and the
\* collection blocks of a branchable collection (truncate only).
\* Rust: crates/database/db/src/database/mod.rs DB::advance_on_commit;
\* crates/database/db/src/merge/merge_handler/mod.rs record_merged;
\* composite.rs has_merged_composite and collection.rs has_merged_collection.
EXTENDS Integers
CONSTANTS
  KeepNewest,   \* TRUE: a late writer keeps a newer entry. FALSE: it replaces it.
  WaitForBump,  \* TRUE: the commit returns after its bump. FALSE: it may return first.
  BumpAtCommit  \* TRUE: the commit advances the generation. FALSE: only entry does.
VARIABLES
  generation,   \* the generation of stored state
  cached,       \* the generation in the one block's cache entry, -1 for none
  pending,      \* merges that began before the purge committed, by generation
  entered,      \* the purge has begun and advanced the generation once
  bumped,       \* the purge's ordered commit callback has run
  returned,     \* the purge has returned to its caller
  resync,       \* the generation the caller's re-sync began in, -1 before it
  resynced      \* the re-sync has recorded its merge
\* Collect the variables for stuttering steps.
vars == <<generation, cached, pending, entered, bumped, returned, resync, resynced>>
\* Nothing is cached. One merge began before the purge, in generation 0.
Init == /\ generation = 0
        /\ cached = -1 \* No entry yet; every generation is nonnegative.
        /\ pending = {0}
        /\ entered = FALSE
        /\ bumped = FALSE
        /\ returned = FALSE
        /\ resync = -1
        /\ resynced = FALSE
\* The purge begins and advances the generation. A merge may begin from here on
\* and still read the state the purge is about to delete, so it joins pending.
Enter == /\ ~entered
         /\ entered' = TRUE
         /\ generation' = generation + 1
         /\ pending' = pending \cup {generation + 1}
         /\ UNCHANGED <<cached, bumped, returned, resync, resynced>>
\* The ordered callback of the purge's commit advances the generation again.
Bump == /\ entered
        /\ ~bumped
        /\ bumped' = TRUE
        /\ generation' = IF BumpAtCommit THEN generation + 1 ELSE generation
        /\ UNCHANGED <<cached, pending, entered, returned, resync, resynced>>
\* The commit returns; the guard makes it wait for the callback.
Return == /\ entered
          /\ ~returned
          /\ WaitForBump => bumped
          /\ returned' = TRUE
          /\ UNCHANGED <<generation, cached, pending, entered, bumped, resync, resynced>>
\* The caller starts a re-sync, whose merge reads the generation first.
BeginResync == /\ returned
               /\ resync = -1
               /\ resync' = generation
               /\ UNCHANGED <<generation, cached, pending, entered, bumped, returned, resynced>>
\* The entry after a merge that began in generation g records itself.
Recorded(g) == IF KeepNewest /\ cached > g
                 THEN cached \* Keep a newer entry.
                 ELSE g      \* Otherwise take the incoming generation.
\* A merge from before the purge records itself, however late.
PublishOld(g) == /\ pending' = pending \ {g} \* This writer is done.
                 /\ cached' = Recorded(g)
                 /\ UNCHANGED <<generation, entered, bumped, returned, resync, resynced>>
\* The re-sync's merge records itself.
PublishResync == /\ resync # -1
                 /\ ~resynced
                 /\ resynced' = TRUE
                 /\ cached' = Recorded(resync)
                 /\ UNCHANGED <<generation, pending, entered, bumped, returned, resync>>
\* Every step may interleave with every other.
Next == \/ Enter
        \/ Bump
        \/ Return
        \/ BeginResync
        \/ \E g \in pending : PublishOld(g)
        \/ PublishResync
\* Start in Init, then take steps of Next.
Spec == Init /\ [][Next]_vars
\* Once the purge's callback ran and the re-sync recorded its merge, the entry
\* counts, whoever records after it.
INV_ResyncHit == (bumped /\ resynced) => cached = generation
\* Until the re-sync records its merge, no entry left by a merge from before
\* the purge counts, so the re-sync is never skipped.
INV_NoStaleHit == (bumped /\ ~resynced) => cached # generation
=============================================================================
