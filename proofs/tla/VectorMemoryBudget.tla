---- MODULE VectorMemoryBudget ----
\* The story, in plain words.
\*
\* A node keeps some of its vector indexes' data in memory, so searches do not
\* read it from storage every time: a DiskANN index's codes, loaded all at
\* once, and single codes a search read on a miss. A merge that is running also
\* keeps the codes it has itself written, until it ends. The operator gives the
\* node a budget: how many bytes all of that may take together. Every worker
\* shares the one budget, a counter of the bytes held. Here every code costs one
\* unit.
\*
\* Who acts:
\*   * merges, which make a new generation of the graph, so the codes in
\*     memory are out of date;
\*   * searches, each reading one generation. A search that finds the codes
\*     out of date reloads them: it drops the old codes, then takes the codes
\*     one by one, each only while the budget has room, and finally publishes
\*     them. A search that finds the codes current may keep a code it read on
\*     a miss, if the budget has room. A reload can also stop half way (an
\*     error, or the search was cancelled). The background sweep's merge is
\*     one of these readers too: its plan reads one committed generation and
\*     reloads the codes like a search (merge.rs `load_codes`), and the merge
\*     that follows keeps a code it read on a miss like a search, at that
\*     generation only. Its reads and fills take room by the same rules.
\*   * the running merge, writing codes into its own transaction: a node's
\*     first code or its new one, or the delete of one. It notes every node it
\*     wrote, so it never reads the shared cache's old code for it. It keeps the
\*     written code too, if the budget has room and no reload is running,
\*     checking both and taking the room as one step: it holds the update a
\*     reload must take to begin. Else it reads the code back from its
\*     transaction. It ends (commits, fails or
\*     is cancelled) and gives all that room back.
\*   * the release after a committed merge. The codes of the generations
\*     before the one the merge made are of no use to any reader from then on,
\*     so the sweep drops them and gives their room back, once the merge's
\*     commit returned, at any later moment. The cache goes on naming the
\*     generation it held, now with no codes: a search of that generation
\*     finds nothing to reload, a search of a newer one does. A reload under
\*     way is left alone.
\*
\* This model follows one live index. VectorCacheVictim.tla follows which
\* idle index a refused search may take codes from, and
\* VectorCacheReclamation.tla how that index's table, or a dropped index's,
\* is taken away.
\*
\* What must never happen:
\*   1. the caches hold more than the budget - INV_BudgetHolds;
\*   2. the counter disagrees with what the caches hold, so room leaks away or
\*      appears from nowhere - INV_Accounted;
\*   3. a reload publishes fewer codes than fit, because other memory of the
\*      same index took the room it needed - INV_FullLoad. Two things may
\*      squeeze it: a reload that was taken over and has not noticed yet (it
\*      lets go at its next step), and the codes a running merge already kept
\*      when the reload began (it lets go when it ends; the codes the reload
\*      left out are read from storage, and kept on a later miss);
\*   4. a running reload loses its claim to anything but a reload of a newer
\*      generation, which throws its work away for nothing -
\*      INV_ClaimLostOnlyToNewer;
\*   5. a merge reads a node it has written from the shared cache, which holds
\*      the code from before the write - INV_OwnWritesNotFromCache;
\*   6. a release drops codes a reader of the newest committed generation
\*      could use - INV_ReleaseOnlyOld;
\*   7. a release takes a running reload's claim - INV_ClaimOnlyTakenByReload;
\*   8. after a release, a search loads again codes as old as those released -
\*      INV_OldReaderLoadsNothing;
\*   9. after a release, a search of a newer generation finds the cache
\*      claiming to be current and loads nothing - INV_NewReaderReloads.
\*
\* Each guard has a RED configuration that removes it and fails:
\*   MC_VectorMemoryBudget_Red_SplitCheck: the room check and the take are
\*     two steps, so two takers both fit into the same room (INV_BudgetHolds);
\*   MC_VectorMemoryBudget_Red_Leak: a reload that stops half way keeps its
\*     room, which nothing ever gives back (INV_Accounted);
\*   MC_VectorMemoryBudget_Red_KeepOld: a reload keeps the old codes until it
\*     publishes, so they hold the room the new ones need (INV_FullLoad);
\*   MC_VectorMemoryBudget_Red_MissesWhileLoading: searches keep missed codes
\*     while a reload runs, taking its room (INV_FullLoad);
\*   MC_VectorMemoryBudget_Red_NoSingleFlight: every search that finds the
\*     codes out of date reloads them, taking over a running reload of the
\*     same generation (INV_ClaimLostOnlyToNewer);
\*   MC_VectorMemoryBudget_Red_StaleFinish: a reload that was taken over still
\*     publishes its older codes, wiping the newer reload's claim
\*     (INV_ClaimLostOnlyToNewer);
\*   MC_VectorMemoryBudget_Red_StepAfterLoss: a reload that was taken over
\*     keeps taking codes instead of stopping (INV_NoTakeAfterLoss);
\*   MC_VectorMemoryBudget_Red_StaleAbandon: an older search's cancellation
\*     clears a newer reload's claim (INV_NoClaimClearedByStaleAbandon);
\*   MC_VectorMemoryBudget_Red_PendingWhileLoading: a pending-list copy is
\*     published while a reload runs and takes its room (INV_FullLoad);
\*   MC_VectorMemoryBudget_Red_StagedUncharged: a merge keeps a written code
\*     without taking room for it (INV_Accounted);
\*   MC_VectorMemoryBudget_Red_StagedWhileLoading: a merge keeps written codes
\*     while a reload runs, taking its room (INV_FullLoad);
\*   MC_VectorMemoryBudget_Red_StagedSplit: a merge looks for a running
\*     reload and takes its room as two steps, so a reload begins between them
\*     and finds its room taken (INV_FullLoad);
\*   MC_VectorMemoryBudget_Red_StagedKept: a merge that ends keeps its room,
\*     which nothing ever gives back (INV_Accounted);
\*   MC_VectorMemoryBudget_Red_StagedTwice: a merge that writes a node again
\*     takes room for it again (INV_Accounted);
\*   MC_VectorMemoryBudget_Red_StagedDelete: a delete drops the kept code and
\*     not its room (INV_Accounted);
\*   MC_VectorMemoryBudget_Red_ForgetRefused: a merge refused room does not
\*     note the node it wrote (INV_OwnWritesNotFromCache);
\*   MC_VectorMemoryBudget_Red_ReleaseCurrent: a release drops codes of the
\*     merge's own generation, which a search loaded after the commit
\*     (INV_ReleaseOnlyOld);
\*   MC_VectorMemoryBudget_Red_ReleaseUncommitted: the release runs for a
\*     merge that has not committed, and drops the codes of the graph that is
\*     still the newest (INV_ReleaseOnlyOld);
\*   MC_VectorMemoryBudget_Red_ReleaseTakesReload: a release wipes the claim
\*     of a running reload, throwing its work away
\*     (INV_ClaimOnlyTakenByReload);
\*   MC_VectorMemoryBudget_Red_ReleaseKeepsRoom: a release drops the codes
\*     and not their room (INV_Accounted);
\*   MC_VectorMemoryBudget_Red_ReleaseForgets: a released cache names no
\*     generation, so a search of the old one loads all the old codes again
\*     (INV_OldReaderLoadsNothing);
\*   MC_VectorMemoryBudget_Red_ReleaseNamesMerged: a released cache names the
\*     merge's generation while holding none of its codes, so no search of it
\*     loads them (INV_NewReaderReloads).
\*
\* Correspondence with the Rust code (crates/database/db/src/index/vector/):
\*   used, Limit     budget.rs MemoryBudget (`used`, `limit`), MemoryBudget::take
\*   Take            budget.rs Charge::grow, Charge::cover (one compare-and-swap)
\*   cache           engine/diskann/cache.rs Loaded: `version`, `loading`,
\*                   `codes` with `codes_charge`, `misses` with `misses_charge`
\*   Begin           engine/diskann/reload.rs Reload::begin, reached through
\*                   cache.rs CodeCache::begin_reload from
\*                   engine/diskann/record.rs DiskAnn::refresh_codes
\*   Owns, by        engine/diskann/reload.rs Reload::owned and the ticket
\*                   CodeCache::next_ticket draws for each reload
\*   Step            engine/diskann/reload.rs Reload::insert, Reload::stop
\*   Finish          engine/diskann/reload.rs Reload::finish,
\*                   engine/diskann/cache.rs CodeCache::replace_charged
\*   Abandon         engine/diskann/reload.rs Drop for Reload, budget.rs Drop
\*                   for Charge
\*   Fill            engine/diskann/cache.rs CodeCache::insert_at
\*   staged, noted   engine/diskann/record.rs MergeCodes: the Written::Held
\*                   entries of `written`, with `charge`; every entry of it
\*   MergePut,       engine/diskann/record.rs DiskAnn::put_code, delete_code,
\*   MergeDelete     note_code_written and MergeCodes::note;
\*                   engine/diskann/cache.rs CodeCache::hold_room, which holds
\*                   the update Reload::begin takes across the check and the
\*                   charge; MergeCodes::note asks for it only when a code
\*                   needs room
\*   MergeEnd        engine/diskann/merge.rs Drop for Merging, budget.rs Drop
\*                   for Charge
\*   Release         rebuild_task.rs commit_merge, after the commit returned;
\*                   index.rs VectorIndex::release_merged_codes with the
\*                   version in engine/diskann/merge.rs MergeOutcome;
\*                   engine/diskann/cache.rs CodeCache::release_superseded
\*   the cache read  engine/diskann/record.rs DiskAnn::written_code, cache_for
\* The pending-list copy (engine/diskann/pending_cache.rs PendingCache::publish_if,
\* called by engine/diskann/cache.rs CodeCache::publish_pending) is the
\* one-code `pending` holder. It is cleared when a reload begins, and the
\* publish and its no-reload check share one exclusive update, so it cannot
\* take the room codes need.
\*
\* Abstractions: one index, one unit per code. A generation here is a version
\* of one epoch and training, or of a later epoch: a truncate moves the index
\* to a new epoch, whose codes are newer than any of the one before, so its
\* reload takes over as a later generation's does. A rebuild starts a new
\* training, and within one epoch neither training's reload takes over the
\* other's while it runs (reload.rs Reload::begin), which is one more refusal
\* of Begin, and neither covers the other, so a release takes neither's codes
\* for the other's merge. A miss filled at the very moment
\* a reload swaps the codes out is charged to the old copy and held until that
\* copy is reclaimed; that is at most one code per concurrent search, and it is
\* left out here. A reload that begins while a merge holds written codes does
\* not take their room back: the merge's memory is its own, it is released when
\* the merge ends, and the budget holds either way.

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    \* The searches that run, each one at a time.
    Searches,
    \* The budget, in codes.
    Limit,
    \* How many codes the index has.
    Codes,
    \* The newest generation a merge can make.
    MaxGen,
    \* The nodes the running merge may write a code for.
    Nodes,
    \* Guard: checking for room and taking it are one step.
    AtomicTake,
    \* Guard: a reload that stops gives its room back.
    ReleaseOnDrop,
    \* Guard: a reload drops the old codes before it takes new ones.
    DropOldFirst,
    \* Guard: no missed code is kept while a reload runs.
    NoMissesWhileLoading,
    \* Guard: only one search reloads a generation.
    SingleFlight,
    \* Guard: a reload publishes only while it still owns its generation.
    OwnedFinish,
    \* Guard: a reload that was taken over stops taking codes.
    OwnedStep,
    \* Guard: a search that does not own the claim cannot clear it on abandon.
    OwnedAbandon,
    \* Guard: a pending-list copy is not published while a reload runs.
    NoPendingWhileLoading,
    \* Guard: a merge takes room for a written code it keeps.
    StagedCharged,
    \* Guard: a merge takes no room for a written code while a reload runs.
    NoStagedWhileLoading,
    \* Guard: no reload begins between a merge's look for one and its take.
    KeepHoldsUpdate,
    \* Guard: a merge that ends gives the room of its written codes back.
    ReleaseStagedOnEnd,
    \* Guard: a node written again takes no more room.
    ChargeOnce,
    \* Guard: deleting a node's code gives its room back.
    DeleteReleases,
    \* Guard: a node whose code was refused room is still noted as written.
    RememberRefused,
    \* Guard: a release drops only codes older than the merge's generation.
    ReleaseOldOnly,
    \* Guard: a release runs only for a merge that has committed.
    ReleaseCommitted,
    \* Guard: a release leaves a running reload alone.
    ReleaseKeepsReload,
    \* Guard: a release gives the room of what it drops back.
    ReleaseGivesRoom,
    \* The generation a released cache names: "held", the one it named before
    \* (the guard); "none"; or "merged", the merge's.
    ReleasedName

VARIABLES
    \* The bytes (codes) the budget counter says are held.
    used,
    \* The bytes the one pending-list copy holds.
    pending,
    \* The newest generation merged.
    gen,
    \* The codes in memory: the generation they belong to, the generation a
    \* reload is loading (0 for none) and the search running it (NoOne for
    \* none), how many loaded codes and missed codes.
    cache,
    \* What each search is doing.
    load,
    \* The last reload that published: its generation, how many codes it
    \* published, and whether an older reload took room while it ran.
    published,
    \* A stale search cleared another reload's claim when it was abandoned.
    staleAbandon,
    \* The nodes whose written code the running merge keeps in memory.
    staged,
    \* The nodes the running merge remembers it wrote.
    noted,
    \* The nodes the running merge's transaction really wrote.
    wrote,
    \* The nodes the running merge saw room for and has not yet taken it for
    \* (the split RED only; with the guard the two are one step).
    deciding,
    \* A release dropped codes a reader of the newest committed generation
    \* could have used.
    droppedCurrent

\* Every variable, for stuttering steps.
vars == <<used, pending, gen, cache, load, published, staleAbandon,
          staged, noted, wrote, deciding, droppedCurrent>>

\* What the running merge holds, for the steps that leave it alone.
merging == <<staged, noted, wrote, deciding>>

\* Stands for no search: the reload claim nobody holds.
NoOne == "none"

\* A search doing nothing: no generation, nothing held, nothing scanned, no
\* refusal excused, no claim lost (`lost` is the generation of whatever took
\* its claim, 0 while it has lost none), no code taken after that loss, and no
\* merge codes held beside it (`beside` counts those the running merge kept
\* when the reload began).
Idle == [phase |-> "idle", g |-> 0, have |-> 0, scanned |-> 0,
         full |-> FALSE, excused |-> FALSE, lost |-> 0, late |-> FALSE,
         beside |-> 0]

\* The smaller of two numbers.
Min(a, b) == IF a < b THEN a ELSE b

\* Adds up what a set of searches holds, one search at a time.
RECURSIVE HeldBy(_)
HeldBy(S) == IF S = {} THEN 0
             \* Take any search out, add what it holds to what the rest hold.
             ELSE LET s == CHOOSE x \in S : TRUE
                  IN load[s].have + HeldBy(S \ {s})

\* The search's reload is running: scanning codes, or between a check and a take.
Loading(s) == load[s].phase \in {"loading", "adding"}

\* Search s still holds the claim on its reload. Each reload has a claim of
\* its own (Rust draws a ticket per reload): a generation alone would let a
\* reload that was taken over mistake a later reload of its generation for
\* its own.
Owns(s) == cache.loading = load[s].g /\ cache.by = s

\* A reload that was taken over holds room right now, which excuses a
\* refusal: it gives the room back at its next step.
StaleHolds(s) == \E t \in Searches :
                    \* t is another search, reloading,
                    /\ t # s
                    /\ Loading(t)
                    \* that no longer holds its claim,
                    /\ ~Owns(t)
                    \* and still holds some room.
                    /\ load[t].have > 0

\* The searches after the claim's holder loses it to a reload of generation g:
\* the holder remembers what took it.
LoseClaim(l, g) == IF cache.by \in Searches /\ Loading(cache.by)
                   THEN [l EXCEPT ![cache.by].lost = g]
                   ELSE l

\* Nothing held, generation 1 merged, no codes in memory, every search idle.
Init ==
    \* The budget counter starts empty.
    /\ used = 0
    \* No pending-list copy is held.
    /\ pending = 0
    \* The first graph exists.
    /\ gen = 1
    \* No codes are loaded yet: generation 0 is older than any search's.
    /\ cache = [generation |-> 0, loading |-> 0, by |-> NoOne, codes |-> 0,
                 misses |-> 0]
    \* Every search starts idle.
    /\ load = [s \in Searches |-> Idle]
    \* No reload has published; a full one stands in so the invariant holds.
    /\ published = [g |-> 0, have |-> Min(Codes, Limit), excused |-> FALSE,
                    beside |-> 0]
    \* No stale search has cleared another reload's claim.
    /\ staleAbandon = FALSE
    \* No merge has written anything.
    /\ staged = {}
    /\ noted = {}
    /\ wrote = {}
    /\ deciding = {}
    \* No release has dropped anything.
    /\ droppedCurrent = FALSE

\* A merge makes a newer generation, so the codes in memory are out of date.
Merge ==
    \* There is a newer generation left to make;
    /\ gen < MaxGen
    \* the graph moves on to it.
    /\ gen' = gen + 1
    \* Nothing else changes.
    /\ UNCHANGED <<used, pending, cache, load, published, staleAbandon, merging,
                   droppedCurrent>>

\* Search s, reading generation g, finds the codes out of date and reloads.
Begin(s, g) ==
    \* The search is idle,
    /\ load[s].phase = "idle"
    \* the codes in memory are older than its generation,
    /\ cache.generation < g
    \* and, with single flight, no reload of g or newer is already running.
    /\ SingleFlight => cache.loading < g
    \* With the old codes dropped first, their room goes back now and the
    \* cache holds nothing while the reload runs; without, they stay.
    /\ IF DropOldFirst
       THEN /\ used' = used - cache.codes - cache.misses - pending
            /\ pending' = 0
            /\ cache' = [generation |-> cache.generation, loading |-> g,
                         by |-> s, codes |-> 0, misses |-> 0]
       ELSE /\ used' = used
            /\ pending' = pending
            /\ cache' = [cache EXCEPT !.loading = g, !.by = s]
    \* The search starts loading g with nothing held and nothing scanned.
    \* and whoever held the claim loses it to this reload.
    /\ load' = [LoseClaim(load, g) EXCEPT
                   ![s] = [Idle EXCEPT !.phase = "loading", !.g = g,
                                       !.beside = Cardinality(staged)]]
    \* The generation, the last publish and the merge are unchanged.
    /\ UNCHANGED <<gen, published, staleAbandon, merging, droppedCurrent>>

\* The reload gives up its room (when it releases on drop) and becomes idle.
StopReload(s) ==
    \* The room it held goes back, unless the release is missing.
    /\ used' = IF ReleaseOnDrop THEN used - load[s].have ELSE used
    \* The search is idle again.
    /\ load' = [load EXCEPT ![s] = Idle]

\* Search s takes its next code, if the budget has room.
Step(s) ==
    \* The search is scanning codes and has some left.
    /\ load[s].phase = "loading"
    /\ load[s].scanned < Codes
    /\ IF load[s].full
       \* Once refused, every later code is skipped.
       THEN /\ load' = [load EXCEPT ![s].scanned = @ + 1]
            /\ UNCHANGED <<used, cache>>
       ELSE IF ~Owns(s)
       \* Another reload took the generation over. With the guard this one
       \* lets go now; without it, it keeps taking codes (the stale-step RED).
       THEN IF OwnedStep
            THEN /\ StopReload(s)
                 /\ UNCHANGED cache
            ELSE IF used + 1 <= Limit
                 THEN /\ used' = used + 1
                      /\ load' = [load EXCEPT ![s].have = @ + 1,
                                           ![s].scanned = @ + 1,
                                           ![s].late = TRUE]
                      /\ UNCHANGED cache
                 ELSE /\ load' = [load EXCEPT ![s].full = TRUE,
                                           ![s].scanned = @ + 1,
                                           ![s].late = TRUE]
                      /\ UNCHANGED <<used, cache>>
       ELSE IF used + 1 <= Limit
       \* There is room: take it (in one step), or remember the check and
       \* take it in a later step (the split RED).
       THEN IF AtomicTake
            THEN /\ used' = used + 1
                 /\ load' = [load EXCEPT ![s].have = @ + 1, ![s].scanned = @ + 1]
                 /\ UNCHANGED cache
            ELSE /\ load' = [load EXCEPT ![s].phase = "adding"]
                 /\ UNCHANGED <<used, cache>>
       \* No room: this code and every later one are left out, and the
       \* refusal is excused only if an older reload holds room.
       ELSE /\ load' = [load EXCEPT ![s].full = TRUE, ![s].scanned = @ + 1,
                                    ![s].excused = @ \/ StaleHolds(s)]
            /\ UNCHANGED <<used, cache>>
    \* The generation and the last publish are unchanged.
    /\ UNCHANGED <<gen, pending, published, staleAbandon, merging, droppedCurrent>>

\* The split RED's second half: take the room the earlier check saw.
Add(s) ==
    \* The search checked for room in an earlier step;
    /\ load[s].phase = "adding"
    \* now it takes it, whatever happened meanwhile.
    /\ used' = used + 1
    \* It holds one more code and moves on to the next.
    /\ load' = [load EXCEPT ![s].phase = "loading", ![s].have = @ + 1,
                            ![s].scanned = @ + 1]
    \* Nothing else changes.
    /\ UNCHANGED <<gen, pending, cache, published, staleAbandon, merging,
                   droppedCurrent>>

\* Search s has scanned every code and publishes what it loaded.
Finish(s) ==
    \* The search has scanned every code.
    /\ load[s].phase = "loading"
    /\ load[s].scanned = Codes
    \* Whether it still owns its generation.
    /\ LET owned == Owns(s)
           \* It publishes if its codes are newer, and, with the ownership
           \* guard, only while it still owns the generation.
           install == /\ cache.generation < load[s].g
                      /\ OwnedFinish => owned
       IN IF install
          \* The cache now holds its codes; what the cache held goes back.
          \* Publishing takes no room beyond what the reload took: in Rust
          \* each step reserves Codes::bound_with_one_more, which covers the
          \* index table once shrunk to fit, so replace_charged's settle only
          \* gives room back (a_reload_stopped_by_the_budget_keeps_the_codes_it_took).
          THEN /\ used' = used - cache.codes - cache.misses
               /\ cache' = [generation |-> load[s].g, loading |-> 0,
                            by |-> NoOne, codes |-> load[s].have, misses |-> 0]
               \* Remember what this publish held, for INV_FullLoad.
               /\ published' = [g |-> load[s].g, have |-> load[s].have,
                                excused |-> load[s].excused,
                                beside |-> load[s].beside]
               \* The search is idle; a reload whose claim this publish
               \* wiped loses it to this generation.
               /\ load' = [LoseClaim(load, load[s].g) EXCEPT ![s] = Idle]
          \* Not published: its codes are dropped like a stopped reload's.
          ELSE /\ StopReload(s)
               /\ UNCHANGED <<cache, published>>
    \* The generation is unchanged.
    /\ UNCHANGED <<pending, gen, staleAbandon, merging, droppedCurrent>>

\* Search s's reload stops half way: an error, or the search was cancelled.
Abandon(s) ==
    \* The search is reloading.
    /\ Loading(s)
    \* It gives up its room (if released on drop) and is idle.
    /\ StopReload(s)
    \* If it still owns its generation, it hands it back, so the next search
    \* reloads it.
    /\ cache' = IF Owns(s) \/ ~OwnedAbandon
                THEN [cache EXCEPT !.loading = 0, !.by = NoOne]
                ELSE cache
    \* Without the guard, abandoning a stale search can clear a newer claim.
    /\ staleAbandon' = (staleAbandon \/
         (~OwnedAbandon /\ ~Owns(s) /\
          cache.by \in Searches /\ Loading(cache.by)))
    \* The generation and the last publish are unchanged.
    /\ UNCHANGED <<pending, gen, published, merging, droppedCurrent>>

\* A search publishes one pending-list copy, if the budget has room and no
\* reload is running. It is a holder just like a missed code.
Publish(s) ==
    \* The search reads through the cache between reloads,
    /\ load[s].phase = "idle"
    \* it has no pending copy yet,
    /\ pending = 0
    \* with the guard, no reload is running,
    /\ NoPendingWhileLoading => cache.loading = 0
    \* and the budget has room, taken in the same step.
    /\ used + 1 <= Limit
    /\ used' = used + 1
    \* The cache keeps the pending copy.
    /\ pending' = 1
    \* Nothing else changes.
    /\ UNCHANGED <<gen, cache, load, published, staleAbandon, merging, droppedCurrent>>

\* An idle search keeps a code it read on a miss, if the budget has room.
Fill(s) ==
    \* The search is idle (it reads through the cache);
    /\ load[s].phase = "idle"
    \* some code is neither loaded nor kept as a miss;
    /\ cache.codes + cache.misses < Codes
    \* with the guard, no reload is running;
    /\ NoMissesWhileLoading => cache.loading = 0
    \* and the budget has room, taken in the same step.
    /\ used + 1 <= Limit
    /\ used' = used + 1
    \* The cache keeps one more missed code.
    /\ cache' = [cache EXCEPT !.misses = @ + 1]
    \* Nothing else changes.
    /\ UNCHANGED <<pending, gen, load, published, staleAbandon, merging, droppedCurrent>>

\* The running merge writes node n's code into its transaction: n's first
\* write, or one more.
MergePut(n) ==
    \* The merge is one task: it is not between a look and a take.
    /\ deciding = {}
    \* The transaction now holds a code of n that the cache does not.
    /\ wrote' = wrote \cup {n}
    \* Room may be taken only if no reload runs (with the guard) and the
    \* budget has it.
    /\ LET room == /\ NoStagedWhileLoading => cache.loading = 0
                   /\ used + 1 <= Limit
       IN IF n \in staged
          \* Kept already: the room it holds is the room it needs. Without the
          \* guard it is charged again.
          THEN /\ used' = IF ~ChargeOnce /\ used + 1 <= Limit
                          THEN used + 1 ELSE used
               /\ UNCHANGED <<staged, noted, deciding>>
          ELSE IF room /\ ~KeepHoldsUpdate
          \* The split RED: note the node and only look now; take later.
          THEN /\ deciding' = {n}
               /\ noted' = noted \cup {n}
               /\ UNCHANGED <<used, staged>>
          ELSE IF room
          \* Kept, its room taken in the same step (unless the guard is off).
          THEN /\ used' = IF StagedCharged THEN used + 1 ELSE used
               /\ staged' = staged \cup {n}
               /\ noted' = noted \cup {n}
               /\ UNCHANGED deciding
          \* No room: not kept. With the guard it is still noted as written.
          ELSE /\ noted' = IF RememberRefused THEN noted \cup {n} ELSE noted
               /\ UNCHANGED <<used, staged, deciding>>
    \* Nothing else changes.
    /\ UNCHANGED <<pending, gen, cache, load, published, staleAbandon,
                   droppedCurrent>>

\* The split RED's second half: the merge takes the room its earlier look saw,
\* if the counter still has it, whatever reload began meanwhile.
MergeTake(n) ==
    /\ n \in deciding
    /\ IF used + 1 <= Limit
       THEN /\ used' = used + 1
            /\ staged' = staged \cup {n}
       ELSE UNCHANGED <<used, staged>>
    /\ deciding' = {}
    /\ UNCHANGED <<pending, gen, cache, load, published, staleAbandon,
                   noted, wrote, droppedCurrent>>

\* The running merge deletes node n's code in its transaction.
MergeDelete(n) ==
    /\ deciding = {}
    /\ UNCHANGED deciding
    \* The transaction no longer holds the code the cache may still hold.
    /\ wrote' = wrote \cup {n}
    \* The merge notes that the node has no code now.
    /\ noted' = noted \cup {n}
    \* It drops the code it kept, if it kept one,
    /\ staged' = staged \ {n}
    \* and gives its room back (unless the guard is off).
    /\ used' = IF n \in staged /\ DeleteReleases THEN used - 1 ELSE used
    \* Nothing else changes.
    /\ UNCHANGED <<pending, gen, cache, load, published, staleAbandon,
                   droppedCurrent>>

\* The running merge ends: it committed, failed or was cancelled.
MergeEnd ==
    \* It had written something and is between no look and take.
    /\ wrote # {}
    /\ deciding = {}
    /\ UNCHANGED deciding
    \* The room of every code it kept goes back (unless the guard is off).
    /\ used' = IF ReleaseStagedOnEnd THEN used - Cardinality(staged) ELSE used
    \* What it kept and noted goes with it, and the next merge starts clean.
    /\ staged' = {}
    /\ noted' = {}
    /\ wrote' = {}
    \* Nothing else changes.
    /\ UNCHANGED <<pending, gen, cache, load, published, staleAbandon,
                   droppedCurrent>>

\* The sweep releases the codes the merge that made generation g made old. It
\* runs after that merge committed, however long after.
Release(g) ==
    \* The merge committed (without the guard, it may be the next one, which
    \* has not).
    /\ g \in 2..(IF ReleaseCommitted THEN gen ELSE gen + 1)
    \* The cache names a generation,
    /\ cache.generation > 0
    \* with the guard, one older than the merge's,
    /\ ReleaseOldOnly => cache.generation < g
    \* and, with the guard, no reload is under way.
    /\ ReleaseKeepsReload => cache.loading = 0
    \* The room of the codes and misses goes back (unless the guard is off).
    /\ used' = IF ReleaseGivesRoom THEN used - cache.codes - cache.misses
               ELSE used
    \* Nothing is held any more, and the cache names what it named before.
    /\ cache' = [generation |-> CASE ReleasedName = "held" -> cache.generation
                                  [] ReleasedName = "none" -> 0
                                  [] ReleasedName = "merged" -> g,
                 loading |-> 0, by |-> NoOne, codes |-> 0, misses |-> 0]
    \* Remember a drop of codes the newest committed graph's readers use.
    /\ droppedCurrent' = (droppedCurrent \/
         (cache.generation >= gen /\ cache.codes + cache.misses > 0))
    \* Nothing else changes.
    /\ UNCHANGED <<pending, gen, load, published, staleAbandon, merging>>

\* One thing happens: a merge commits, its release runs, the running merge
\* writes or ends, or a search acts.
Next ==
    \/ Merge
    \/ \E g \in 2..(MaxGen + 1) : Release(g)
    \/ MergeEnd
    \/ \E n \in Nodes : MergePut(n) \/ MergeTake(n) \/ MergeDelete(n)
    \/ \E s \in Searches :
        \* A search may reload any generation merged so far.
        \/ \E g \in 1..gen : Begin(s, g)
        \/ Step(s)
        \/ Add(s)
        \/ Finish(s)
        \/ Abandon(s)
        \/ Fill(s)
        \/ Publish(s)

\* Start in Init and take steps of Next forever.
Spec == Init /\ [][Next]_vars

\* Promise: the caches never hold more than the budget.
INV_BudgetHolds == used <= Limit

\* Promise: the counter is exactly what the codes, the misses, every running
\* reload and the running merge's kept codes hold.
INV_Accounted == used = pending + cache.codes + cache.misses + HeldBy(Searches)
                        + Cardinality(staged)

\* Promise: a published reload holds every code that fits in the budget beside
\* what a running merge already kept when it began, unless a reload that was
\* taken over still held room when it was refused.
INV_FullLoad == published.excused
                \/ published.have >= Min(Codes, Limit - published.beside)

\* Promise: every node the running merge has written is one it remembers
\* writing, so it never reads the shared cache's older code for it.
INV_OwnWritesNotFromCache == wrote \subseteq noted

\* Promise: a running reload that lost its claim lost it to a reload of a
\* newer generation, never to one of its own or an older one.
INV_ClaimLostOnlyToNewer == \A s \in Searches :
    \* Either it lost no claim, or what took it is newer than it.
    Loading(s) => (load[s].lost = 0 \/ load[s].lost > load[s].g)

\* Promise: a reload that lost its claim takes no later code.
INV_NoTakeAfterLoss == \A s \in Searches :
    \* A running reload has never taken a code after losing its claim.
    Loading(s) => ~load[s].late

\* Promise: abandoning a search that no longer owns the claim leaves it alone.
INV_NoClaimClearedByStaleAbandon == staleAbandon = FALSE

\* Promise: a release never drops codes a reader of the newest committed
\* generation could use.
INV_ReleaseOnlyOld == droppedCurrent = FALSE

\* Promise: a running reload that nothing took over still holds its claim.
INV_ClaimOnlyTakenByReload == \A s \in Searches :
    \* It runs and no reload or publish took its claim, so the claim is its own.
    (Loading(s) /\ load[s].lost = 0) => Owns(s)

\* Promise: no reload loads codes of a generation that codes were already
\* published for, whether they were released since or not.
INV_OldReaderLoadsNothing == \A s \in Searches :
    \* The claim's holder loads something newer than the last publish.
    (Loading(s) /\ Owns(s)) => load[s].g > published.g

\* Promise: the cache never names a generation newer than the last codes
\* published into it, so every newer reader finds something to load.
INV_NewReaderReloads == cache.generation <= published.g

\* Searches are interchangeable, and so are the nodes a merge writes.
Symmetry == Permutations(Searches) \cup Permutations(Nodes)

====
