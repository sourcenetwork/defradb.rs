---- MODULE VectorCacheReclamation ----
\* The story, in plain words.
\*
\* A node keeps the codes of its DiskANN indexes in memory, all under one
\* byte budget. Room is first-come, so an index that loaded its codes long
\* ago and is no longer searched can hold the room a busy index needs. The
\* busy index may then take the idle one's codes away: reclamation.
\*
\* This model follows the code table of one index, the victim, while
\* everything else on the node goes on around it: searches read the table and
\* keep misses in it, a merge makes a reload replace it, the index is
\* dropped, a merge commits and releases the codes it made old, and another
\* index (the requester) asks the budget for room. A
\* merge reads and fills the table through the same calls as a search
\* (cache.rs `get_at`, `insert_at`), each holding the table only while it
\* copies one code, so the searches of this model stand for merges too. A
\* merge does not count as a search of the index, though: it never Touches,
\* so reclamation may take the table mid-merge, and the merge then reads
\* storage.
\* Which index is picked as the victim is VectorCacheVictim.tla's subject;
\* this model starts where a victim has been picked.
\*
\* Taking the table is three steps, and the others can run between them:
\*   1. Check   the taker looks at the table: it holds bytes.
\*   2. Swap    it swaps an empty table in, if the table is still the one
\*              it looked at.
\*   3. Confirm it looks again: was the index searched since the check? If
\*              so the old table goes back (Restore); if not the eviction
\*              stands (Commit).
\*
\* What must never happen:
\*   * the caches hold more than the budget (INV_Budget);
\*   * a table a search is still reading, taken away by reclamation or by a
\*     drop, stops being paid for, so its room is handed out twice
\*     (INV_PinnedCharge);
\*   * an index searched after the check loses its codes (INV_NoActiveVictim);
\*   * a table other than the one checked is thrown away (INV_SameTable);
\*   * a reload in progress loses its claim to reclamation
\*     (INV_ReloadKeepsClaim);
\*   * a dropped index gets a usable table back (INV_DroppedStaysDropped);
\*   * codes released after a merge come back, because a take that had
\*     emptied the table put the old one back over the release
\*     (INV_ReleaseStands);
\*   * a search or a merge keeps a code of another generation than the
\*     table's (INV_SearchMissGeneration). A generation here is the version
\*     the codes belong to: an epoch, a training and a graph generation of it.
\*
\* One thing is allowed on purpose and is not a bug here: a reload gives the
\* old table's room back at once, even while a search still reads it. That
\* is the memory budget's own rule (VectorMemoryBudget.tla: a reload may
\* briefly overlap its old and new generation), so INV_PinnedCharge speaks
\* only of tables retired by reclamation or by a drop.
\*
\* Sizes are one unit: the budget has room for one table, a table with codes
\* or a kept miss holds one unit, and the requester's codes hold one unit.
\*
\* Each action and the Rust code it models
\* (crates/database/db/src/index/vector/engine/diskann/):
\*   Touch        reclamation.rs Search::begin, Activity::publish
\*   Pin, Unpin   cache.rs CodeCache::get_at (a search or a merge holding the
\*                table it loaded while it copies a code)
\*   ReloadBegin  reload.rs Reload::begin
\*   ReloadFinish reload.rs Reload::finish, cache.rs CodeCache::replace_charged
\*   MergeRelease cache.rs CodeCache::release_superseded
\*   Drop         reclamation.rs CodeCaches::evict, cache.rs CodeCache::detach
\*   SearchFill   record.rs code_under and back_edges.rs presence, for a
\*                search or a merge with its version, and cache.rs
\*                CodeCache::insert_at
\*   OtherTake    ../../budget.rs Charge::grow (the requester keeping a code)
\*   OtherGive    ../../budget.rs Charge::release
\*   Check        cache.rs CodeCache::idle
\*   Swap, SwapFail, Restore, Commit
\*                cache.rs CodeCache::take
\*   Drain        the last search reading a retired table lets go:
\*                ../../budget.rs Charge's Drop
\*
\* Guard by guard, the RED configuration that removes it:
\*   HoldsBytes     MC_VectorCacheReclamation_Red_EmptyVictim.cfg and
\*                  MC_VectorCacheReclamation_Red_EmptyVictimDropped.cfg
\*   SameTable      MC_VectorCacheReclamation_Red_SameTable.cfg
\*   Recheck        MC_VectorCacheReclamation_Red_NoRecheck.cfg
\*   KeepCharge     MC_VectorCacheReclamation_Red_KeepCharge.cfg
\*   RoomCheck      MC_VectorCacheReclamation_Red_RoomCheck.cfg
\*   SameGeneration MC_VectorCacheReclamation_Red_SameGeneration.cfg
\*   RestoreGuard   MC_VectorCacheReclamation_Red_RestoreGuard.cfg
\*   ReleaseReplaces
\*                  MC_VectorCacheReclamation_Red_ReleaseReplaces.cfg

\* Natural numbers count table versions, generations and units of room.
EXTENDS Naturals

\* Each switch is one guard of the code; a RED run turns one off.
CONSTANTS
    \* The taker only takes a table that holds bytes.
    HoldsBytes,
    \* The swap only replaces the table the taker looked at.
    SameTable,
    \* After the swap the taker checks again whether the index was searched.
    Recheck,
    \* A table taken away keeps its charge while anyone still holds it.
    KeepCharge,
    \* Room is only handed out when it fits in the budget.
    RoomCheck,
    \* A search or a merge keeps a code only in a table of its own generation.
    SameGeneration,
    \* A restore only replaces the empty table the taker put in.
    RestoreGuard,
    \* A release after a merge replaces the table even when it holds nothing.
    ReleaseReplaces

\* The victim's published table.
VARIABLES
    \* Which table object is published; every replacement is a new number.
    version,
    \* Whether the published table holds bytes (codes or a kept miss).
    holds,
    \* Whether the published table carries a reload's claim.
    claim,
    \* Whether the published table is the dead one of a dropped index.
    dropped,
    \* The generation the published table belongs to.
    gen,
    \* Whether a search is reading the published table right now.
    pinned,
    \* The generation of the miss the published table keeps; zero for none.
    miss

\* A table that was taken away while someone could still hold it.
VARIABLES
    \* How it was retired ("none" when there is no such table), whether it
    \* held bytes, the charge it still has, and whether a search reads it.
    old

\* The rest of the node and the taker.
VARIABLES
    \* The units the requester holds.
    other,
    \* Where the taker is: "idle", "checked" or "swapped".
    phase,
    \* The table version the taker looked at; zero outside a take.
    seen,
    \* The version of the empty table the taker swapped in; zero before.
    put,
    \* Whether the victim was searched since the taker's check.
    touched

\* What went wrong so far; the invariants read these.
VARIABLES
    \* An eviction stood although the index was searched after the check.
    tookActive,
    \* A reload's claimed table was swapped away.
    lostClaim,
    \* A dropped index's dead table was replaced by a usable one.
    undropped,
    \* A table other than the checked one was swapped away.
    wrongTable,
    \* A release ran after the taker's swap and before its second look.
    released,
    \* The second look put an old table back after such a release.
    unreleased

\* Every variable, for the steps that leave most of them alone.
vars == <<version, holds, claim, dropped, gen, pinned, miss,
          old, other, phase, seen, put, touched,
          tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* The most table versions one run makes, to keep the run finite.
MaxVersion == 5
\* The newest generation a merge reaches in one run.
MaxGen == 2

\* No retired table.
NoOld == [how |-> "none", bytes |-> FALSE, charge |-> 0, pinned |-> FALSE]

\* The units charged to the budget: the published table's, the retired
\* table's and the requester's.
Used == (IF holds THEN 1 ELSE 0) + old.charge + other

\* Whether one more unit may be taken. With RoomCheck off anything may.
Room == ~RoomCheck \/ Used = 0

\* At first the victim has a loaded table of generation one and all the room.
Init ==
    \* Table number one, holding codes, no reload, not dropped.
    /\ version = 1 /\ holds = TRUE /\ claim = FALSE /\ dropped = FALSE
    \* Generation one, nobody reading, no miss kept.
    /\ gen = 1 /\ pinned = FALSE /\ miss = 0
    \* No retired table, and the requester holds nothing.
    /\ old = NoOld /\ other = 0
    \* The taker is not at work.
    /\ phase = "idle" /\ seen = 0 /\ put = 0 /\ touched = FALSE
    \* Nothing has gone wrong.
    /\ tookActive = FALSE /\ lostClaim = FALSE
    /\ undropped = FALSE /\ wrongTable = FALSE
    /\ released = FALSE /\ unreleased = FALSE

\* A search of the victim begins. Only a take in progress cares.
Touch ==
    \* A take is in progress and has not seen a search yet.
    /\ phase # "idle" /\ ~touched
    \* Now the index has been searched since the check.
    /\ touched' = TRUE
    \* Nothing else changes.
    /\ UNCHANGED <<version, holds, claim, dropped, gen, pinned, miss,
                   old, other, phase, seen, put,
                   tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* A search starts reading the published table.
Pin ==
    \* Only a table with bytes is worth holding, and one reader is enough.
    /\ holds /\ ~pinned
    \* The table is now being read.
    /\ pinned' = TRUE
    \* Nothing else changes.
    /\ UNCHANGED <<version, holds, claim, dropped, gen, miss,
                   old, other, phase, seen, put, touched,
                   tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* The search reading the published table lets go.
Unpin ==
    \* Someone is reading it.
    /\ pinned
    \* Nobody is any more; a published table stays charged all the same.
    /\ pinned' = FALSE
    \* Nothing else changes.
    /\ UNCHANGED <<version, holds, claim, dropped, gen, miss,
                   old, other, phase, seen, put, touched,
                   tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* A merge ran: one search claims the reload and drops the old codes first.
ReloadBegin ==
    \* The index is alive, nobody reloads yet, and a newer generation exists.
    /\ ~dropped /\ ~claim /\ gen < MaxGen /\ version < MaxVersion
    \* A new, empty table carrying the claim is published.
    /\ version' = version + 1 /\ holds' = FALSE /\ claim' = TRUE
    \* The old table's room goes back at once, read or not: the budget's own
    \* rule for reloads. Its reader and its miss go with it.
    /\ pinned' = FALSE /\ miss' = 0
    \* Nothing else changes.
    /\ UNCHANGED <<dropped, gen, old, other, phase, seen, put, touched,
                   tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* The reload publishes the new generation's codes, as many as fit.
ReloadFinish ==
    \* The published table still carries the claim.
    /\ claim /\ version < MaxVersion
    \* The codes are kept only when the budget has room for them.
    /\ \E fits \in BOOLEAN : /\ (fits => Room)
                             \* The new table holds them, or stays empty.
                             /\ holds' = fits
    \* A new table of the next generation, with no claim, is published.
    /\ version' = version + 1 /\ claim' = FALSE /\ gen' = gen + 1
    \* Nobody reads it yet and it keeps no miss.
    /\ pinned' = FALSE /\ miss' = 0
    \* Nothing else changes.
    /\ UNCHANGED <<dropped, old, other, phase, seen, put, touched,
                   tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* A merge committed, so the codes of the generation before it are released:
\* an empty table naming the same generation is published.
MergeRelease ==
    \* The index is alive, no reload claims the table, and a merge could have
    \* made a newer generation.
    /\ ~dropped /\ ~claim /\ gen < MaxGen /\ version < MaxVersion
    \* With the guard the table is replaced even when it holds nothing;
    \* without it, an empty table is left as it is.
    /\ IF ReleaseReplaces \/ holds
       \* A new, empty table: the old one's room, reader and miss go with it.
       THEN /\ version' = version + 1 /\ holds' = FALSE
            /\ pinned' = FALSE /\ miss' = 0
       ELSE UNCHANGED <<version, holds, pinned, miss>>
    \* Remember a release that ran while a take still had its second look due.
    /\ released' = (released \/ phase = "swapped")
    \* Nothing else changes.
    /\ UNCHANGED <<claim, dropped, gen, old, other, phase, seen, put, touched,
                   tookActive, lostClaim, undropped, wrongTable, unreleased>>

\* The index is dropped: its table is replaced by a dead one for good.
Drop ==
    \* It was alive, and the one slot for a retired table is free if needed.
    /\ ~dropped /\ version < MaxVersion /\ (pinned => old.how = "none")
    \* A dead, empty table is published.
    /\ dropped' = TRUE /\ holds' = FALSE /\ claim' = FALSE
    \* It is a new table object.
    /\ version' = version + 1
    \* A table still being read keeps its charge until its reader lets go.
    /\ old' = IF pinned
              THEN [how |-> "drop", bytes |-> holds,
                    charge |-> IF holds THEN 1 ELSE 0, pinned |-> TRUE]
              \* A table nobody reads is freed at once.
              ELSE old
    \* Nobody reads the dead table and it keeps no miss.
    /\ pinned' = FALSE /\ miss' = 0
    \* Nothing else changes.
    /\ UNCHANGED <<gen, other, phase, seen, put, touched,
                   tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* A search that read a code from storage keeps it in the table.
SearchFill ==
    \* The table is alive, not being reloaded, empty, and there is room.
    /\ ~dropped /\ ~claim /\ ~holds /\ Room
    \* The search reads at some generation, old or new.
    /\ \E snapshot \in 1..MaxGen :
          \* It keeps the code only in a table of that same generation.
          /\ (SameGeneration => snapshot = gen)
          \* The kept miss carries the search's generation.
          /\ miss' = snapshot
    \* The table now holds bytes.
    /\ holds' = TRUE
    \* Nothing else changes.
    /\ UNCHANGED <<version, claim, dropped, gen, pinned, old, other, phase,
                   seen, put, touched,
                   tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* The requester keeps a code: one unit, if it fits.
OtherTake ==
    \* It holds nothing yet and the budget has room.
    /\ other = 0 /\ Room
    \* It holds one unit.
    /\ other' = 1
    \* Nothing else changes.
    /\ UNCHANGED <<version, holds, claim, dropped, gen, pinned, miss,
                   old, phase, seen, put, touched,
                   tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* The requester gives its unit back.
OtherGive ==
    \* It holds one.
    /\ other = 1
    \* It holds none.
    /\ other' = 0
    \* Nothing else changes.
    /\ UNCHANGED <<version, holds, claim, dropped, gen, pinned, miss,
                   old, phase, seen, put, touched,
                   tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* Step 1 of a take: the taker looks at the victim's table.
Check ==
    \* No take is in progress, and the table holds bytes. A table a reload
    \* claimed and a dropped index's dead table never hold any, which is what
    \* keeps both out of reach.
    /\ phase = "idle" /\ (HoldsBytes => holds)
    \* The taker remembers which table it saw.
    /\ phase' = "checked" /\ seen' = version
    \* From now on a search of the victim counts.
    /\ touched' = FALSE
    \* Nothing else changes.
    /\ UNCHANGED <<version, holds, claim, dropped, gen, pinned, miss,
                   old, other, put,
                   tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* Step 2 fails: the table was replaced since the check, so nothing is taken.
SwapFail ==
    \* The taker checked, compares, and finds another table published.
    /\ phase = "checked" /\ SameTable /\ version # seen
    \* The take is over.
    /\ phase' = "idle" /\ seen' = 0
    \* Nothing else changes.
    /\ UNCHANGED <<version, holds, claim, dropped, gen, pinned, miss,
                   old, other, put, touched,
                   tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* Step 2 succeeds: an empty table of the same generation is swapped in.
Swap ==
    \* The taker checked, and the published table is the one it saw.
    /\ phase = "checked" /\ (SameTable => version = seen)
    \* The one slot for a retired table is free, and versions remain.
    /\ old.how = "none" /\ version < MaxVersion
    \* The old table is retired. The taker itself still holds it, so it keeps
    \* its charge whether or not a search reads it.
    /\ old' = [how |-> "reclaim", bytes |-> holds,
               charge |-> IF holds /\ KeepCharge THEN 1 ELSE 0,
               pinned |-> pinned]
    \* The empty table is a new object; the taker remembers it.
    /\ version' = version + 1 /\ put' = version + 1
    \* It holds nothing, claims nothing, and is an ordinary live table.
    /\ holds' = FALSE /\ claim' = FALSE /\ dropped' = FALSE
    \* Nobody reads it yet and it keeps no miss. The generation stays.
    /\ pinned' = FALSE /\ miss' = 0
    \* Remember each thing that should never have been swapped away.
    /\ lostClaim' = (lostClaim \/ claim)
    \* A dead table replaced by a live one brings a dropped index back.
    /\ undropped' = (undropped \/ dropped)
    \* A table other than the checked one was thrown away.
    /\ wrongTable' = (wrongTable \/ version # seen)
    \* The taker moves on to its second look.
    /\ phase' = "swapped"
    \* No release has run over this take's empty table yet.
    /\ released' = FALSE
    \* Nothing else changes.
    /\ UNCHANGED <<gen, other, seen, touched, tookActive, unreleased>>

\* Step 3, the index was searched since the check: the old table goes back.
Restore ==
    \* The taker swapped, looks again, and sees a search; the empty table it
    \* put in is still the published one.
    /\ phase = "swapped" /\ Recheck /\ touched
    /\ (RestoreGuard => version = put)
    \* Versions remain for one more publish.
    /\ version < MaxVersion
    \* The old table is published again, with the charge it never lost.
    /\ version' = version + 1 /\ holds' = old.bytes /\ pinned' = old.pinned
    \* Whatever the empty table kept meanwhile is dropped with it.
    /\ miss' = 0
    \* Remember codes put back after a release had given them up.
    /\ unreleased' = (unreleased \/ released)
    \* No table is retired any more, and the take is over.
    /\ old' = NoOld /\ phase' = "idle" /\ seen' = 0 /\ put' = 0
    \* Nothing else changes.
    /\ UNCHANGED <<claim, dropped, gen, other, touched,
                   tookActive, lostClaim, undropped, wrongTable, released>>

\* Step 3, the eviction stands.
Commit ==
    \* The taker swapped, and either saw no search, or did not look, or a
    \* reload or a drop has already replaced the empty table.
    /\ phase = "swapped" /\ (~Recheck \/ ~touched \/ version # put)
    \* An eviction that stands on an index searched since the check, with
    \* the empty table still published, is the bug the second look prevents.
    /\ tookActive' = (tookActive \/ (touched /\ version = put))
    \* The taker lets go of the old table: if no search reads it, it is freed.
    /\ old' = IF old.pinned THEN old ELSE NoOld
    \* The take is over.
    /\ phase' = "idle" /\ seen' = 0 /\ put' = 0
    \* Nothing else changes.
    /\ UNCHANGED <<version, holds, claim, dropped, gen, pinned, miss,
                   other, touched,
                   lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* The search reading a retired table lets go.
Drain ==
    \* There is a retired table and a search reads it.
    /\ old.how # "none" /\ old.pinned
    \* While the taker still holds the table it stays charged; otherwise the
    \* last holder is gone and the table is freed.
    /\ old' = IF phase = "swapped" THEN [old EXCEPT !.pinned = FALSE] ELSE NoOld
    \* Nothing else changes.
    /\ UNCHANGED <<version, holds, claim, dropped, gen, pinned, miss,
                   other, phase, seen, put, touched,
                   tookActive, lostClaim, undropped, wrongTable,
                   released, unreleased>>

\* Everything that can happen next.
Next ==
    \* Searches of the victim.
    \/ Touch \/ Pin \/ Unpin \/ SearchFill
    \* Reloads and a drop.
    \/ ReloadBegin \/ ReloadFinish \/ MergeRelease \/ Drop
    \* The requester and the budget.
    \/ OtherTake \/ OtherGive
    \* The take and the readers of what it retired.
    \/ Check \/ SwapFail \/ Swap \/ Restore \/ Commit \/ Drain

\* A run starts at Init and takes Next steps, or stands still.
Spec == Init /\ [][Next]_vars

\* The caches never hold more than the budget's one unit.
INV_Budget == Used <= 1

\* A table with bytes that reclamation or a drop took away is still paid for
\* while a search reads it or the taker holds it.
INV_PinnedCharge ==
    \* It was retired by reclamation or a drop, and it held bytes,
    (old.how \in {"reclaim", "drop"} /\ old.bytes
        \* and a search or the taker still holds it:
        /\ (old.pinned \/ phase = "swapped"))
    \* then its unit is still charged.
    => old.charge = 1

\* No eviction stands on an index that was searched after the taker's check.
INV_NoActiveVictim == ~tookActive

\* The swap never throws away a table other than the one the taker checked.
INV_SameTable == ~wrongTable

\* Reclamation never takes the table a reload has claimed.
INV_ReloadKeepsClaim == ~lostClaim

\* A dropped index never gets a usable table back.
INV_DroppedStaysDropped == ~undropped

\* Codes a release gave up stay given up: no take puts them back.
INV_ReleaseStands == ~unreleased

\* A miss a search or a merge kept belongs to the generation of the table
\* that holds it.
INV_SearchMissGeneration == miss # 0 => miss = gen
====
