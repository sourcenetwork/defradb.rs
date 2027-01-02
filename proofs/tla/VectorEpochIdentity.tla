---------------- MODULE VectorEpochIdentity ----------------
\* A truncate prepares or aborts a switch, then publishes its epoch and debt.
\* A crash loses only preparation. Reopen resumes durable cleanup.
\* Caches and a saved merge plan must never be mistaken for another epoch.
\* Rust: crates/database/db/src/index/vector/index.rs begin_epoch_cleanup, cleanup_page, merge.
\* Rust: crates/database/db/src/index/vector/engine/diskann/cache.rs get_at.
EXTENDS Naturals, FiniteSets
\* Each negative control removes one identity or recovery contract.
CONSTANT Bug
\* Epoch zero has caches and a prepared merge; two switches can follow it.
VARIABLES live, debt, keys, prepared, opened, dropped, badLoaded, badPending, badPlan, badResume, survivor,
          loadedAt, pendingAt, planAt
\* loadedAt, pendingAt and planAt are the epochs the loaded codes, the pending
\* copy and the saved merge plan were taken from, or None when there is none.
\* These are all the durable and volatile state components.
vars == <<live, debt, keys, prepared, opened, dropped, badLoaded, badPending, badPlan, badResume, survivor, loadedAt, pendingAt, planAt>>
\* A graph has two keys, enough to interrupt between bounded pages.
Build(e) == {<<e, 1>>, <<e, 2>>}
\* Three is the absent-cleanup marker, outside the modeled epochs zero to two.
None == 3
\* Initially the live graph, cache copies and saved plan all name epoch zero.
Init == /\ live = 0 /\ debt = None /\ keys = Build(0)
        /\ prepared = FALSE /\ opened = TRUE /\ dropped = FALSE
        /\ badLoaded = FALSE /\ badPending = FALSE /\ badPlan = FALSE
        /\ badResume = FALSE /\ survivor = None
        /\ loadedAt = 0 /\ pendingAt = 0 /\ planAt = 0
\* Preparation has no durable effect and may be discarded.
Prepare == /\ opened /\ ~dropped /\ live < 2 /\ debt = None /\ ~prepared
           /\ prepared' = TRUE /\ UNCHANGED <<live, debt, keys, opened, dropped, badLoaded, badPending, badPlan, badResume, survivor, loadedAt, pendingAt, planAt>>
\* An aborted attempt leaves the durable pointer and data untouched.
Abort == /\ prepared /\ prepared' = FALSE
         /\ UNCHANGED <<live, debt, keys, opened, dropped, badLoaded, badPending, badPlan, badResume, survivor, loadedAt, pendingAt, planAt>>
\* The pointer and cleanup marker publish in the same committed step.
Switch == /\ prepared /\ opened /\ ~dropped
          /\ (survivor = None \/ Bug = "survivor")
          /\ debt' = IF Bug = "split" THEN None ELSE live
          /\ live' = live + 1 /\ keys' = keys \union Build(live + 1)
          /\ prepared' = FALSE /\ UNCHANGED <<opened, dropped, badLoaded, badPending, badPlan, badResume, survivor, loadedAt, pendingAt, planAt>>
\* A crash leaves the cleanup cursor and all committed keys durable.
Crash == /\ opened /\ opened' = FALSE /\ prepared' = FALSE
         \* Caches and a saved plan live in memory and are lost with the process.
         /\ loadedAt' = None /\ pendingAt' = None /\ planAt' = None
         /\ UNCHANGED <<live, debt, keys, dropped, badLoaded, badPending, badPlan, badResume, survivor>>
\* Startup resumes the durable marker without another truncate.
Open == /\ ~opened /\ opened' = TRUE
        /\ badResume' = (Bug = "no resume" /\ debt # None)
        /\ UNCHANGED <<live, debt, keys, prepared, dropped, badLoaded, badPending, badPlan, survivor, loadedAt, pendingAt, planAt>>
\* One transaction deletes one retired key, never a live key.
Clean == /\ opened /\ debt # None /\ Bug # "no resume"
         /\ LET old == {k \in keys : k[1] = debt}
            IN /\ keys' = IF old = {} THEN keys ELSE keys \ {CHOOSE k \in old : TRUE}
               /\ debt' = IF old = {} THEN None ELSE debt
         /\ UNCHANGED <<live, prepared, opened, dropped, badLoaded, badPending, badPlan, badResume, survivor, loadedAt, pendingAt, planAt>>
\* A generation restarts at zero in every epoch, so a cache keyed on the
\* generation alone matches a copy from any epoch. Hit(at) is whether a cache
\* taken at epoch `at` is used: the code compares the epoch too (cache.rs
\* get_at and pending_cache.rs Tag compare codec.rs Version); the planted bug
\* compares only the generation.
Hit(at, bug) == at # None /\ (Bug = bug \/ at = live)
\* A search uses its loaded codes on a hit and reloads them from the live
\* epoch on a miss; using a copy from another epoch is the violation.
LoadedRead == /\ opened /\ ~dropped
              /\ badLoaded' = (badLoaded \/ (Hit(loadedAt, "loaded") /\ loadedAt # live))
              /\ loadedAt' = IF Hit(loadedAt, "loaded") THEN loadedAt ELSE live
              /\ UNCHANGED <<live, debt, keys, prepared, opened, dropped, badPending, badPlan, badResume, survivor, pendingAt, planAt>>
\* The pending-log copy works the same way, even though log heads repeat.
PendingRead == /\ opened /\ ~dropped
               /\ badPending' = (badPending \/ (Hit(pendingAt, "pending") /\ pendingAt # live))
               /\ pendingAt' = IF Hit(pendingAt, "pending") THEN pendingAt ELSE live
               /\ UNCHANGED <<live, debt, keys, prepared, opened, dropped, badLoaded, badPlan, badResume, survivor, loadedAt, planAt>>
\* The rebuild sweep saves a merge plan read on the live epoch.
PlanMerge == /\ opened /\ ~dropped /\ planAt = None /\ planAt' = live
             /\ UNCHANGED <<live, debt, keys, prepared, opened, dropped, badLoaded, badPending, badPlan, badResume, survivor, loadedAt, pendingAt>>
\* Applying the plan checks its epoch against the live one (merge.rs merge)
\* and does nothing on a mismatch; the planted bug skips that check, so a
\* plan from a retired epoch would change the new build.
Merge == /\ opened /\ ~dropped /\ planAt # None
         /\ badPlan' = (badPlan \/ (Hit(planAt, "plan") /\ planAt # live))
         /\ planAt' = None
         /\ UNCHANGED <<live, debt, keys, prepared, opened, dropped, badLoaded, badPending, badResume, survivor, loadedAt, pendingAt>>
\* Drop reclaims all remaining builds and metadata, not only the live build.
Drop == /\ opened /\ ~dropped /\ dropped' = TRUE /\ prepared' = FALSE
        /\ keys' = IF Bug = "drop" THEN {k \in keys : k[1] # live} ELSE {}
        /\ debt' = None /\ survivor' = None
        /\ UNCHANGED <<live, opened, badLoaded, badPending, badPlan, badResume, loadedAt, pendingAt, planAt>>
\* A create that survived the purge belongs to the current live build.
Create == /\ opened /\ ~dropped /\ survivor = None /\ survivor' = live
          /\ UNCHANGED <<live, debt, keys, prepared, opened, dropped, badLoaded, badPending, badPlan, badResume, loadedAt, pendingAt, planAt>>
\* The next truncate may purge that document before preparing another switch.
Purge == /\ survivor # None /\ survivor' = None
         /\ UNCHANGED <<live, debt, keys, prepared, opened, dropped, badLoaded, badPending, badPlan, badResume, loadedAt, pendingAt, planAt>>
\* Every possible next step is one operation of the actors above.
Next == Prepare \/ Abort \/ Switch \/ Crash \/ Open \/ Clean \/ LoadedRead \/ PendingRead \/ PlanMerge \/ Merge \/ Drop \/ Create \/ Purge
\* Every cache hit names the search's own epoch.
CacheIdentity == ~badLoaded /\ ~badPending
\* A saved plan cannot mutate a different epoch.
PlanIdentity == ~badPlan
\* All non-live graph keys remain reachable by the one cleanup marker.
Reachable == dropped \/ \A k \in keys : k[1] = live \/ k[1] = debt
\* Dropping leaves no retired graph or metadata behind.
DroppedClean == dropped => keys = {} /\ debt = None
\* Reopen must schedule durable cleanup, and a surviving row retains its build.
ResumeScheduled == ~badResume
SurvivorLive == survivor # None => survivor = live
\* Under a stable open, cleanup eventually completes without another switch.
Recovery == (<>[]opened) => []((debt # None) ~> (debt = None))
\* Fair cleanup gets a turn whenever the database remains open.
Spec == Init /\ [][Next]_vars /\ WF_vars(Clean)
===========================================================
