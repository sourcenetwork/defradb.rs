---- MODULE VectorCacheReclamation ----
\* An older index holds the only code table that fits. Readers can pin it.
\* A newer index repeatedly reads from disk and chooses the idle older table.
\* The chosen table can change or its index can drop before eviction runs.
\* Code: crates/database/db/src/index/vector/engine/diskann/reclamation.rs
\* Search::finish, Registry::reclaim, and CodeCaches::evict, and the same
\* directory's cache.rs CodeCache::reclaim and CodeCache::insert_at.
\* Natural numbers count searches, stored generations, and charges.
EXTENDS Naturals
\* Each switch turns off one guard for a negative run.
CONSTANTS ColdOnly, SameTable, LiveOnly, KeepCharge, SkipLoading, SameGeneration
\* The table version, index lifetime, refresh, and last reader of the old table.
VARIABLES version, live, loading, pinned,
          \* The current age and how often the new index had to read from disk.
          age, misses,
          \* A chosen version, or zero when nobody is trying to evict.
          chosen, coldWhenChosen,
          \* The old table's charge (published or retired) and the new charge.
          oldCharge, newCharge,
          \* Remember if an eviction happened and if the checks held.
          evicted, safe,
          \* Remember the generation of any cached miss, or zero if there is none.
          currentMiss
\* The older index uses the budget after its first search.
Init == /\ version = 1 /\ live = TRUE /\ loading = FALSE /\ pinned = FALSE
        \* No newer query, selection, or charge yet.
        /\ age = 0 /\ misses = 0 /\ chosen = 0 /\ coldWhenChosen = TRUE
        \* All room is charged to the older table, with no miss or eviction yet.
        /\ oldCharge = 1 /\ newCharge = 0 /\ evicted = FALSE /\ safe = TRUE /\ currentMiss = 0
\* Bound the warm-up to two searches and the pressure to two reads.
Miss == /\ age < 2 /\ age' = age + 1 /\ misses' = (IF misses < 2 THEN misses + 1 ELSE misses)
        \* Missing a code does not change either table.
        /\ UNCHANGED <<version, live, loading, pinned, chosen, coldWhenChosen, oldCharge, newCharge, evicted, safe, currentMiss>>
\* A search of the old index makes it recent, and can hold on to its table.
ReadOld == /\ live /\ ~evicted /\ pinned' \in BOOLEAN /\ age' = 0
           \* Repeated requests for the new index still saw their misses.
           /\ UNCHANGED <<version, live, loading, misses, chosen, coldWhenChosen, oldCharge, newCharge, evicted, safe, currentMiss>>
\* The refresh may begin or publish a replacement under its own claim.
Refresh == /\ live /\ ~evicted /\ IF loading
                                  \* Finish a refresh by replacing the table and its miss cache.
                                  THEN /\ version = 1 /\ version' = 2 /\ loading' = FALSE /\ currentMiss' = 0
                                  \* Starting a refresh marks the table as unavailable for eviction.
                                  ELSE /\ loading' = TRUE /\ version' = version /\ UNCHANGED currentMiss
           \* A saved candidate continues to name exactly the version observed.
           /\ UNCHANGED <<live, pinned, age, misses, chosen, coldWhenChosen, oldCharge, newCharge, evicted, safe>>
\* A dropped index is no longer a candidate, even if a reader has a handle.
DropIndex == /\ live /\ live' = FALSE
             \* Keep the handle and its charge in this model until it drains.
             \* The generation check is independent of the charge invariant.
            /\ UNCHANGED <<version, loading, pinned, age, misses, chosen, coldWhenChosen, oldCharge, newCharge, evicted, safe, currentMiss>>
\* Only an idle index with allocated room and no refresh is chosen.
Choose == /\ chosen = 0 /\ ~evicted /\ misses >= 2 /\ (~ColdOnly \/ age = 2) /\ live /\ ~loading
          \* Save the version seen during the candidate scan.
          /\ chosen' = version /\ coldWhenChosen' = (age = 2)
          \* Choosing a candidate does not change its table or charges.
          \* Reclaiming the old table gives the new table no charge by itself.
         /\ UNCHANGED <<version, live, loading, pinned, age, misses, oldCharge, newCharge, evicted, safe, currentMiss>>
\* The candidate may have changed since selection, so check it before swapping.
Evict == /\ chosen # 0 /\ ~evicted
         \* The original table must still be current when the swap takes effect.
         /\ (~SameTable \/ chosen = version)
         \* An index that dropped or began a refresh cannot be a victim.
         /\ (~LiveOnly \/ live) /\ (~SkipLoading \/ ~loading)
         \* Remember the cold check at selection and the table checks at eviction.
         /\ safe' = (coldWhenChosen /\ chosen = version /\ live /\ ~loading)
         \* Future searches can now miss in the reclaimed cache.
         /\ evicted' = TRUE
         \* Free the charge immediately only if there is no reader left.
         /\ oldCharge' = IF pinned /\ KeepCharge THEN oldCharge ELSE 0
         /\ UNCHANGED <<version, live, loading, pinned, age, misses, chosen, coldWhenChosen, newCharge, currentMiss>>
\* The last old reader lets go. A retired table can now free its charge.
Drain == /\ pinned /\ pinned' = FALSE
         \* A published table stays charged even if no search is reading it.
         /\ oldCharge' = IF evicted THEN 0 ELSE oldCharge
         \* Ending a read leaves the table version and search history alone.
         /\ UNCHANGED <<version, live, loading, age, misses, chosen, coldWhenChosen, newCharge, evicted, safe, currentMiss>>
\* A new cache admission uses the same atomic budget as the old table.
Admit == /\ oldCharge = 0 /\ newCharge = 0 /\ newCharge' = 1
         \* Admission changes only the charge of the new cache.
         /\ UNCHANGED <<version, live, loading, pinned, age, misses, chosen, coldWhenChosen, oldCharge, evicted, safe, currentMiss>>
\* A point read from an older snapshot can finish after refresh. It may
\* still feed its search, but it can only fill a cache of its own generation.
FillMiss == /\ live /\ ~loading /\ currentMiss = 0
            \* Use either of the two snapshots for the read that just completed.
            /\ \E snapshot \in 1..version :
                  \* Pick a snapshot only if its generation still matches the table.
                  /\ (~SameGeneration \/ snapshot = version)
                  \* The inserted code carries the generation that produced it.
                  /\ currentMiss' = snapshot
            \* The generation check is independent of the charge invariant.
            /\ UNCHANGED <<version, live, loading, pinned, age, misses, chosen, coldWhenChosen, oldCharge, newCharge, evicted, safe>>
\* These are all the steps a search, refresh, or drop can take.
Next == Miss \/ ReadOld \/ Refresh \/ DropIndex \/ Choose \/ Evict \/ Drain \/ Admit \/ FillMiss
\* Workers may also wait without changing the shared state.
Spec == Init /\ [][Next]_<<version, live, loading, pinned, age, misses, chosen, coldWhenChosen, oldCharge, newCharge, evicted, safe, currentMiss>>
\* A successful eviction never removes a recent, replaced, dropped, or loading table.
INV_SafeEviction == safe
\* A table that an old search can still read is still paid for.
INV_PinnedCharge == pinned => oldCharge = 1
\* The two tables together never charge more than the byte budget.
INV_Budget == oldCharge + newCharge <= 1
\* Every stored miss belongs to the generation whose table holds it.
INV_MissGeneration == currentMiss = 0 \/ currentMiss = version
====
