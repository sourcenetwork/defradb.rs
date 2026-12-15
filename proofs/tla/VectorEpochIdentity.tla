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
VARIABLES live, debt, keys, prepared, opened, dropped, badLoaded, badPending, badPlan, badResume, survivor
\* These are all the durable and volatile state components.
vars == <<live, debt, keys, prepared, opened, dropped, badLoaded, badPending, badPlan, badResume, survivor>>
\* A graph has two keys, enough to interrupt between bounded pages.
Build(e) == {<<e, 1>>, <<e, 2>>}
\* Three is the absent-cleanup marker, outside the modeled epochs zero to two.
None == 3
\* Initially the live graph, cache copies and saved plan all name epoch zero.
Init == /\ live = 0 /\ debt = None /\ keys = Build(0)
        /\ prepared = FALSE /\ opened = TRUE /\ dropped = FALSE
        /\ badLoaded = FALSE /\ badPending = FALSE /\ badPlan = FALSE
        /\ badResume = FALSE /\ survivor = None
\* Preparation has no durable effect and may be discarded.
Prepare == /\ opened /\ ~dropped /\ live < 2 /\ debt = None /\ ~prepared
           /\ prepared' = TRUE /\ UNCHANGED <<live, debt, keys, opened, dropped, badLoaded, badPending, badPlan, badResume, survivor>>
\* An aborted attempt leaves the durable pointer and data untouched.
Abort == /\ prepared /\ prepared' = FALSE
         /\ UNCHANGED <<live, debt, keys, opened, dropped, badLoaded, badPending, badPlan, badResume, survivor>>
\* The pointer and cleanup marker publish in the same committed step.
Switch == /\ prepared /\ opened /\ ~dropped
          /\ (survivor = None \/ Bug = "survivor")
          /\ debt' = IF Bug = "split" THEN None ELSE live
          /\ live' = live + 1 /\ keys' = keys \union Build(live + 1)
          /\ prepared' = FALSE /\ UNCHANGED <<opened, dropped, badLoaded, badPending, badPlan, badResume, survivor>>
\* A crash leaves the cleanup cursor and all committed keys durable.
Crash == /\ opened /\ opened' = FALSE /\ prepared' = FALSE
         /\ UNCHANGED <<live, debt, keys, dropped, badLoaded, badPending, badPlan, badResume, survivor>>
\* Startup resumes the durable marker without another truncate.
Open == /\ ~opened /\ opened' = TRUE
        /\ badResume' = (Bug = "no resume" /\ debt # None)
        /\ UNCHANGED <<live, debt, keys, prepared, dropped, badLoaded, badPending, badPlan, survivor>>
\* One transaction deletes one retired key, never a live key.
Clean == /\ opened /\ debt # None /\ Bug # "no resume"
         /\ LET old == {k \in keys : k[1] = debt}
            IN /\ keys' = IF old = {} THEN keys ELSE keys \ {CHOOSE k \in old : TRUE}
               /\ debt' = IF old = {} THEN None ELSE debt
         /\ UNCHANGED <<live, prepared, opened, dropped, badLoaded, badPending, badPlan, badResume, survivor>>
\* Loaded code identity includes the epoch, even if its generation repeats.
LoadedRead == /\ opened /\ ~dropped /\ live > 0
              /\ badLoaded' = (Bug = "loaded")
              /\ UNCHANGED <<live, debt, keys, prepared, opened, dropped, badPending, badPlan, badResume, survivor>>
\* Pending copy identity also includes the epoch, despite repeated log heads.
PendingRead == /\ opened /\ ~dropped /\ live > 0
               /\ badPending' = (Bug = "pending")
               /\ UNCHANGED <<live, debt, keys, prepared, opened, dropped, badLoaded, badPlan, badResume, survivor>>
\* A trained new build still cannot consume the saved epoch-zero merge plan.
Merge == /\ opened /\ ~dropped /\ live > 0
         /\ badPlan' = (Bug = "plan")
         /\ UNCHANGED <<live, debt, keys, prepared, opened, dropped, badLoaded, badPending, badResume, survivor>>
\* Drop reclaims all remaining builds and metadata, not only the live build.
Drop == /\ opened /\ ~dropped /\ dropped' = TRUE /\ prepared' = FALSE
        /\ keys' = IF Bug = "drop" THEN {k \in keys : k[1] # live} ELSE {}
        /\ debt' = None /\ survivor' = None
        /\ UNCHANGED <<live, opened, badLoaded, badPending, badPlan, badResume>>
\* A create that survived the purge belongs to the current live build.
Create == /\ opened /\ ~dropped /\ survivor = None /\ survivor' = live
          /\ UNCHANGED <<live, debt, keys, prepared, opened, dropped, badLoaded, badPending, badPlan, badResume>>
\* The next truncate may purge that document before preparing another switch.
Purge == /\ survivor # None /\ survivor' = None
         /\ UNCHANGED <<live, debt, keys, prepared, opened, dropped, badLoaded, badPending, badPlan, badResume>>
\* Every possible next step is one operation of the actors above.
Next == Prepare \/ Abort \/ Switch \/ Crash \/ Open \/ Clean \/ LoadedRead \/ PendingRead \/ Merge \/ Drop \/ Create \/ Purge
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
