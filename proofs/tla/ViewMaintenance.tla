---- MODULE ViewMaintenance ----
\* The story: a view is kept up to date after its sources change, not inside
\* the change. Each source document belongs to one group of the view, picked
\* by its grouping field. When a writer changes a document, the same
\* transaction appends a note to the view's owed log: which document changed
\* and which version was its head before the write. Nothing else about the
\* view is read or written by the source write.
\*
\* Later a drain takes a page of notes from the front of the log, read on a
\* snapshot. For every document in the page it works out the groups the
\* document is in now (from its current state) and the groups it was in (from
\* every version a note of its in the page names, or, for a lens `Fn` view,
\* from the reverse index; the earliest note's version alone, which #3647
\* once said, is not enough, as this model shows). Each touched group is then re-run in a
\* transaction of its own: it reads the group head key with a validated read
\* (and the view's generation key, `h/vg/`), recomputes which documents are
\* members, and writes the new group version. A member-tree leaf holds the
\* docID and a hash of the head CIDs of the fields the view reads, not the
\* document's version, so a rebuild computes the same member root. A change to
\* no field the view reads moves none of those heads, leaves the hash alone
\* and is skipped (the read-field skip, which needs no older version), but
\* grouping fields are always read, so a
\* move between groups is never skipped. Once
\* every group of the page has committed, the page's notes are removed.
\*
\* A document can also leave the view: its new version is encrypted, so the
\* view skips it (defra.view.encrypted_skip in reqs/defra/views.md) and it is
\* in no group, until a later write puts it back.
\*
\* A document can be created, deleted, or changed so that the view's root
\* filter stops or starts matching it. A created one joins its group: its note
\* names no earlier version, as there is none. A deleted or filtered-out one
\* stays a member of its group, named by its new version, and only its output
\* goes, so the group still records everything its output was computed from. So
\* a rebuild must count such documents as members too, though the query's
\* output leaves them out, and the deleted status and the filter's fields count
\* as read by the view, or the skip would hide the change.
\*
\* One row per group stands for the group's record of its members, wherever the
\* code keeps it: the member tree once the group has had an output, and before
\* that a local member list or the foreign keys that lead to them.
\*
\* Which old source versions GC must keep is the view's retention setting.
\* Under NoHistory, the default, GC keeps only what the owed notes name, and
\* the view must still come out right. Under PreserveHistory the view is one
\* more consumer of its source collections' history, as a downsample view
\* with no retention is: the downsample GC prunes nothing from a collection
\* any of its consumers will not let go of. GC reads its consumers when it
\* starts, so a run that starts once the view has PreserveHistory deletes
\* nothing; one already running when the setting changes may still delete
\* what it chose, as with a downsample view added during a run today.
\*
\* Around the drain: a full rebuild (a refresh) builds a new generation group
\* by group while the drain keeps writing both the serving and the building
\* generation; a view truncate switches to a new, empty serving generation
\* and marks the view truncated until a refresh's build takes over;
\* downsample GC deletes old source versions; the node can crash, losing
\* everything held only in memory.
\*
\* Who acts: writers changing two documents; the drain and its group tasks,
\* several at once on different groups; the rebuild; a truncate; GC; a crash.
\*
\* A rebuild page validates h/vg/ and its reads of the group's sources, as
\* #3647 now says; this model showed the second is needed. While truncated,
\* the drain writes only a building generation, as #3647 now says; it once
\* said the drain discards the notes.
\*
\* What must never happen: once nothing is owed and nothing runs, the
\* serving generation differs from what a full rebuild over the current
\* sources would give (a lost change, a document in two groups or in none);
\* a group's member root differs from a rebuild's at rest; GC deletes a
\* version a pending note names, or a GC run that starts under
\* PreserveHistory deletes anything; the owed gauge differs from the number
\* of notes still owed; a truncated view's empty generation gets output back.
\*
\* Source writes against drains (who conflicts with whom) are in
\* ViewMaintenanceWrite.tla. What one page does to the log is in
\* OwedPage.tla; who asks the drain to run is in OwedWork.tla.
\*
\* Code it models (the drain is planned, see #3647 "When maintenance runs"):
\*   crates/database/db/src/owed/note.rs        owe (the note lands with the write)
\*   crates/database/db/src/owed/page.rs        run_page (plan on a snapshot, then apply)
\*   crates/database/db/src/owed/log.rs         first_page (the plan's snapshot read)
\*   crates/database/db/src/view/ops.rs         DB::refresh_views (the rebuild; today it
\*                                              clears and rebuilds the cache)
\*   crates/database/db/src/downsample/gc.rs    DB::gc_downsample_histories_as (GC of old versions;
\*            it skips a source collection any of its consumers holds, so a
\*            PreserveHistory view joins those consumers)
\*   planned: crates/database/db/src/view/maintain/ (the view owed kind: plan finds old and
\*            new groups, one transaction per group routed by hash(view, grouping ID));
\*   planned: crates/database/db/src/view/rebuild/ (the paged rebuild into a building
\*            generation, and the switch); planned: the view truncate in
\*            crates/database/db/src/collection/ops/truncate/.
EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS
  MaxWrites,            \* how many source writes happen in all
  WriteKinds,           \* which changes a write may make: "Move", "Read", "Unread", "Leave",
                        \* "Create", "Delete", "Filter"
  Unborn,               \* the documents that do not exist at the start
  MaxCrashes,           \* how many times the node may crash
  MaxTruncates,         \* how many view truncates may happen (0 or 1)
  MaxRefreshes,         \* how many refreshes (full rebuilds) may start (0 or 1)
  Gc,                   \* TRUE: downsample GC runs
  OldFrom,              \* where the drain finds a document's old groups:
                        \*   "Every": every version a note in the page names (the fix)
                        \*   "Earliest": the version the earliest note names (#3647 once, bug)
                        \*   "Latest": the version the latest note names (bug)
                        \*   "Current": the document's current state (bug)
                        \*   "Reverse": the reverse index, as a lens Fn view does
  Skip,                 \* TRUE: the read-field skip is on
  SkipReadsGrouping,    \* TRUE: the grouping field is in the read set | FALSE: bug
  SkipReadsStatus,      \* TRUE: the deleted status and the root filter's fields are in it | FALSE: bug
  ValidateHead,         \* TRUE: a group task's read of the group head key is validated
  Rerun,                \* TRUE: a group task that loses a conflict runs again | FALSE: dropped
  RemoveAt,             \* "Commit": notes go once the page's groups committed | "Plan": at plan (bug)
  NoteInTxn,            \* TRUE: the note lands in the write's transaction | FALSE: after it (bug)
  GcHonoursNotes,       \* TRUE: GC keeps every version a pending note names
  GaugeAtPlan,          \* FALSE: the gauge drops when notes are removed | TRUE: at plan (bug)
  TruncDrain,           \* while truncated, the drain writes:
                        \*   "BuildingOnly": only a building generation
                        \*   "Discard": nothing, as #3647 once worded it (bug)
                        \*   "Both": the empty serving generation too (bug)
  RebuildValidatesHead, \* TRUE: a rebuild page reads the group head key it writes validated
  RebuildValidatesSources, \* TRUE: a rebuild page's reads of its group's sources are validated
  RebuildMembers,       \* which documents a rebuild records as a group's members:
                        \*   "All": every one in the group, deleted and filtered-out ones included
                        \*   "Shown": only those with an output (bug)
  LeafKind,             \* what a member-tree leaf holds after the docID:
                        \*   "ReadHeads": a hash of the head CIDs of the fields the view reads
                        \*   "VersionCid": the source version's CID (bug)
  Retention,            \* "NoHistory": GC keeps no version for the view but the noted ones |
                        \* "PreserveHistory": GC prunes nothing from the view's sources |
                        \* "Switch": NoHistory at first, and may switch to PreserveHistory once
  GcHonoursRetention    \* TRUE: GC counts a PreserveHistory view as a consumer | FALSE: bug

\* The documents and the groups, fixed small.
Docs == {"d1", "d2"}
\* Two groups are enough for a move and for a document left in two groups.
Groups == {"k1", "k2"}
\* Where a document is when the view skips it (its version is encrypted): no group.
NoGroup == "none"
\* A document's standing with the view: "in", it shows; "out", the root filter
\* excludes it; "del", it is deleted; "absent", it was never created.
Gone == {"del", "absent"}
\* The other group: a move flips a document's grouping field, and brings a
\* document that is in no group into k1.
Other(k) == IF k = "k1" THEN "k2" ELSE "k1"
\* Where each document starts.
StartGroup == [d \in Docs |-> IF d = "d1" THEN "k1" ELSE "k2"]
\* Generation ids: 1 serves at the start; a truncate and a refresh each take one.
Gens == 1..(1 + MaxTruncates + MaxRefreshes)

\* Every constant takes one of its values.
ASSUME MaxWrites \in Nat /\ MaxCrashes \in Nat
ASSUME WriteKinds \subseteq {"Move", "Read", "Unread", "Leave", "Create", "Delete", "Filter"}
       /\ WriteKinds /= {}
\* Some documents may not exist at the start.
ASSUME Unborn \subseteq Docs
ASSUME RebuildMembers \in {"All", "Shown"}
ASSUME MaxTruncates \in 0..1 /\ MaxRefreshes \in 0..1
ASSUME OldFrom \in {"Every", "Earliest", "Latest", "Current", "Reverse"}
ASSUME RemoveAt \in {"Commit", "Plan"}
ASSUME TruncDrain \in {"BuildingOnly", "Discard", "Both"}
ASSUME LeafKind \in {"ReadHeads", "VersionCid"}
ASSUME Retention \in {"NoHistory", "PreserveHistory", "Switch"}
ASSUME {Gc, Skip, SkipReadsGrouping, SkipReadsStatus, ValidateHead, Rerun, NoteInTxn,
        GcHonoursNotes, GaugeAtPlan, RebuildValidatesHead,
        RebuildValidatesSources, GcHonoursRetention} \subseteq BOOLEAN

VARIABLES
  hist,      \* each document's versions in order: [g: group, r: read field, u: unread field,
             \* p: its standing]. One not created yet has a stand-in first version, "absent"
  writes,    \* how many source writes have committed
  pruned,    \* each document's versions GC has deleted
  log,       \* the owed notes: [pos, doc, prev] (prev: the head before the write)
  nextPos,   \* the position the next note takes
  pend,      \* bug only: notes of committed writes not yet appended
  gauge,     \* the gauge defradb.view.maintenance.owed
  leaf,      \* per generation, group, document: its member-tree leaf value, 0 if none
  ghead,     \* per generation, per group: the group head key's version
  sg,        \* the serving generation
  bg,        \* the building generation, 0 for none
  nextGen,   \* the id the next generation takes
  trunc,     \* whether the view is marked truncated
  truncGen,  \* the empty generation the truncate made, 0 for none
  vgv,       \* the version of the generation key h/vg/
  passed,    \* the groups the rebuild has written into the building generation
  rpage,     \* the rebuild page in flight (on) and its snapshot
  page,      \* the drain page: whether one runs (on), its notes and waiting tasks
  open,      \* group tasks that have read their snapshot and not committed
  gcPlan,    \* GC's planned delete: {} or {<<doc, version, whether planned under PreserveHistory>>}
  crashes,   \* crashes so far
  truncs,    \* truncates so far
  refreshes, \* refreshes so far
  preserve   \* whether the view's retention setting is PreserveHistory now

\* Every variable, for stuttering.
vars == <<hist, writes, pruned, log, nextPos, pend, gauge, leaf, ghead, sg, bg,
          nextGen, trunc, truncGen, vgv, passed, rpage, page, open, gcPlan,
          crashes, truncs, refreshes, preserve>>

\* A document's head version number and its current state.
Tip(d) == Len(hist[d])
\* The state at the head.
Cur(d) == hist[d][Tip(d)]
\* No drain page: nothing planned, no task waiting.
NoPage == [on |-> FALSE, notes |-> {}, todo |-> {}]
\* No rebuild page in flight.
NoRPage == [on |-> FALSE, k |-> "k1", gen |-> 0, lrow |-> [d \in Docs |-> 0], gh |-> 0, vg |-> 0,
            hs |-> [d \in Docs |-> 0], was |-> [d \in Docs |-> NoGroup]]
\* The generations still in use: serving and building.
LiveGens == {sg} \cup (IF bg > 0 THEN {bg} ELSE {})
\* A group with no members.
EmptyRow == [d \in Docs |-> 0]
\* The fields the view reads: r; the grouping field, unless one bug drops it; and
\* the document's standing (its deleted status and the fields the root filter
\* tests), unless the other does.
ReadOf(s) == <<IF SkipReadsGrouping THEN s.g ELSE NoGroup, s.r,
               IF SkipReadsStatus THEN s.p ELSE "in">>

\* The generations the drain writes now: serving and building, except that
\* while truncated the switch decides.
Targets ==
  LET building == IF bg > 0 THEN {bg} ELSE {}
  IN IF ~trunc THEN {sg} \cup building
     ELSE CASE TruncDrain = "BuildingOnly" -> building
            [] TruncDrain = "Discard"      -> {}
            [] TruncDrain = "Both"         -> {sg} \cup building

\* The groups a document was in, from the notes of the page.
OldGroups(d, notes) ==
  LET mine  == {n \in notes : n.doc = d}
      first == CHOOSE n \in mine : \A m \in mine : n.pos <= m.pos
      last  == CHOOSE n \in mine : \A m \in mine : n.pos >= m.pos
      v     == IF OldFrom = "Earliest" THEN first.prev ELSE last.prev
  IN CASE OldFrom = "Every" ->
            \* every version a note of the page names, the pruned ones unknown
            {hist[d][n.prev].g : n \in {m \in mine : m.prev \notin pruned[d]}}
       [] OldFrom \in {"Earliest", "Latest"} ->
            \* a pruned version cannot be read, so its group is unknown
            IF v \in pruned[d] THEN {} ELSE {hist[d][v].g}
       [] OldFrom = "Current" -> {Cur(d).g}
       [] OldFrom = "Reverse" ->
            \* the reverse index: every group a generation lists it in
            {k \in Groups : \E G \in Targets : leaf[G][k][d] > 0}

\* The latest version up to v that changed a field the view reads: the
\* version whose field blocks are the read fields' heads at v. A write that
\* changes no read field writes no block for one, so it leaves them alone.
LastReadChange(d, v) ==
  CHOOSE w \in 1..v : /\ (w = 1 \/ ReadOf(hist[d][w]) # ReadOf(hist[d][w - 1]))
                      /\ \A x \in (w + 1)..v : ReadOf(hist[d][x]) = ReadOf(hist[d][x - 1])
\* A member-tree leaf for document d at version v. With "ReadHeads" it is a
\* hash of the read fields' head CIDs (here 1000 plus the version that last
\* changed one), so it names the writes behind the values, and an edit to no
\* read field leaves it alone. The bug stores the version's CID (here
\* 100 + v), so skipped edits change the root a rebuild would compute.
LeafOf(d, v) ==
  IF LeafKind = "ReadHeads" THEN 1000 + LastReadChange(d, v)
  ELSE 100 + v                                            \* the bug: the version itself

\* The skip: the document stays as it is in this group when its leaf equals
\* the leaf of its current version: no field the view reads changed. With
\* read-head hashes this needs no older version, so GC never disables it.
\* With version CIDs it compares the read fields of the version the leaf names.
Skippable(G, k, d) ==
  /\ Skip                                       \* the skip is on
  /\ leaf[G][k][d] > 0                          \* the document is a member
  /\ IF LeafKind = "ReadHeads"
     THEN leaf[G][k][d] = LeafOf(d, Tip(d))     \* same read heads
     ELSE ReadOf(hist[d][leaf[G][k][d] - 100]) = ReadOf(Cur(d))   \* same read fields

\* A group task's new rows for group k in generation G: each document of the
\* task is a member if its current group is k, else not. The leaf row is the
\* group version (the member tree).
NewLeafRow(G, k, ds) ==
  [d \in Docs |->
     IF d \notin ds THEN leaf[G][k][d]          \* not this task's document
     ELSE IF Skippable(G, k, d) THEN leaf[G][k][d]   \* skipped: unchanged
     ELSE IF Cur(d).g = k THEN LeafOf(d, Tip(d)) ELSE 0]   \* in or out by its group
\* The leaves a full rebuild should write for group k: every document in it,
\* deleted and filtered-out ones included.
FullLeafRow(k) == [d \in Docs |-> IF Cur(d).g = k THEN LeafOf(d, Tip(d)) ELSE 0]
\* The leaves it does write: those, or, in the bug, only the documents that show.
RebuildRow(k) == [d \in Docs |-> IF RebuildMembers = "All" \/ Cur(d).p = "in"
                                  THEN FullLeafRow(k)[d] ELSE 0]

\* The starting state: both documents at version 1, the serving generation
\* built, nothing owed.
Init ==
  /\ hist = [d \in Docs |-> <<[g |-> IF d \in Unborn THEN NoGroup ELSE StartGroup[d], r |-> 0, u |-> 0,
                             p |-> IF d \in Unborn THEN "absent" ELSE "in"]>>]   \* one version each
  /\ writes = 0                                \* no write yet
  /\ pruned = [d \in Docs |-> {}]              \* nothing pruned
  /\ log = {} /\ nextPos = 1 /\ pend = {}      \* nothing owed
  /\ gauge = 0                                 \* the gauge reads zero
  /\ leaf = [G \in Gens |-> [k \in Groups |->  \* generation 1 is built; others empty
             IF G = 1 THEN [d \in Docs |-> IF d \notin Unborn /\ StartGroup[d] = k THEN LeafOf(d, 1) ELSE 0]
             ELSE EmptyRow]]
  /\ ghead = [G \in Gens |-> [k \in Groups |-> 0]]   \* head keys at their first value
  /\ sg = 1 /\ bg = 0 /\ nextGen = 2           \* generation 1 serves, none builds
  /\ trunc = FALSE /\ truncGen = 0             \* not truncated
  /\ vgv = 0 /\ passed = {} /\ rpage = NoRPage   \* no rebuild
  /\ page = NoPage /\ open = {}                 \* the drain is idle
  /\ gcPlan = {}                               \* GC is idle
  /\ crashes = 0 /\ truncs = 0 /\ refreshes = 0   \* nothing has happened
  /\ preserve = (Retention = "PreserveHistory")   \* the setting at the start

\* A source write commits: a new version of d, and in the same transaction
\* the note naming d and the head before the write. The bug appends the note
\* in a later step instead.
Write(d, kind) ==
  /\ writes < MaxWrites                        \* writers have more to do
  /\ IF kind = "Create" THEN Cur(d).p = "absent" ELSE Cur(d).p \notin Gone   \* created once; a deleted one takes no write
  /\ LET s == Cur(d)                           \* the state before the write
         t == CASE kind = "Move"   -> [s EXCEPT !.g = Other(s.g)]   \* change group
                [] kind = "Read"   -> [s EXCEPT !.r = 1 - s.r]      \* change a read field
                [] kind = "Unread" -> [s EXCEPT !.u = 1 - s.u]      \* change a field no one reads
                [] kind = "Leave"  -> [s EXCEPT !.g = NoGroup]      \* encrypted: in no group
                [] kind = "Create" -> [s EXCEPT !.g = StartGroup[d], !.p = "in"]   \* its first version
                [] kind = "Delete" -> [s EXCEPT !.p = "del"]        \* deleted: still of its group
                [] kind = "Filter" -> [s EXCEPT !.p = IF s.p = "in" THEN "out" ELSE "in"]   \* stop or start matching
         n == [doc |-> d, prev |-> Tip(d)]    \* the note's content
     IN /\ hist' = [hist EXCEPT ![d] = Append(@, t)]   \* the new version
        /\ IF NoteInTxn
           THEN /\ log' = log \cup {[pos |-> nextPos, doc |-> d, prev |-> Tip(d)]}   \* it lands
                /\ nextPos' = nextPos + 1      \* the note takes the next position
                /\ gauge' = gauge + 1          \* and the gauge counts it
                /\ UNCHANGED pend
           ELSE /\ pend' = pend \cup {n}       \* the bug: the note is still to come
                /\ UNCHANGED <<log, nextPos, gauge>>
  /\ writes' = writes + 1                      \* one more write done
  /\ UNCHANGED <<pruned, leaf, ghead, sg, bg, nextGen, trunc, truncGen, vgv,
                 passed, rpage, page, open, gcPlan, crashes, truncs, refreshes>>

\* Bug only: a note written outside the write's transaction lands later.
AppendPending(n) ==
  /\ n \in pend                                \* a note still to come
  /\ log' = log \cup {[pos |-> nextPos, doc |-> n.doc, prev |-> n.prev]}   \* it lands
  /\ nextPos' = nextPos + 1                    \* at the next position
  /\ gauge' = gauge + 1                        \* counted
  /\ pend' = pend \ {n}                        \* no longer to come
  /\ UNCHANGED <<hist, writes, pruned, leaf, ghead, sg, bg, nextGen, trunc, truncGen,
                 vgv, passed, rpage, page, open, gcPlan, crashes, truncs, refreshes>>

\* The drain plans a page on a snapshot: every note up to a cut. For each
\* document in it, the touched groups are its old groups and its current one;
\* one task per touched group carries the page's documents that touch it.
Plan ==
  /\ ~page.on /\ log /= {}                \* idle, with notes owed
  /\ \E cut \in {n.pos : n \in log} :          \* the page ends at some note
       LET planned == {n \in log : n.pos <= cut}           \* the page's notes
           ds      == {n.doc : n \in planned}              \* the page's documents
           \* old and new groups; NoGroup is none, so it is left out
           touched(d) == (OldGroups(d, planned) \cup {Cur(d).g}) \ {NoGroup}
           ks      == UNION {touched(d) : d \in ds}        \* every touched group
       IN /\ page' = [on |-> TRUE, notes |-> {n.pos : n \in planned},
                      todo  |-> {[k |-> k, docs |-> {d \in ds : k \in touched(d)}] : k \in ks}]
          /\ IF RemoveAt = "Plan"
             THEN /\ log' = log \ planned      \* the bug: notes go before their groups commit
                  /\ gauge' = gauge - Cardinality(planned)
             ELSE /\ UNCHANGED log
                  /\ gauge' = IF GaugeAtPlan THEN gauge - Cardinality(planned) ELSE gauge
  /\ UNCHANGED <<hist, writes, pruned, nextPos, pend, leaf, ghead, sg, bg, nextGen,
                 trunc, truncGen, vgv, passed, rpage, open, gcPlan, crashes, truncs, refreshes>>

\* A group task starts on its worker: it reads its snapshot, the group head
\* keys and h/vg/, and computes the new row for each generation it writes.
\* Routing by hash(view, grouping ID) means one task per group at a time.
TaskBegin(t) ==
  /\ page.on /\ t \in page.todo         \* a task of the current page
  /\ ~\E o \in open : o.k = t.k                \* its group's worker is free
  /\ LET tg == Targets IN                      \* the generations it writes
     open' = open \cup {[k |-> t.k, docs |-> t.docs, tg |-> tg,
                         lrows |-> [G \in tg |-> NewLeafRow(G, t.k, t.docs)], \* leaf rows
                         gh |-> [G \in tg |-> ghead[G][t.k]],              \* head keys read
                         vg |-> vgv]}                                      \* h/vg/ read
  /\ page' = [page EXCEPT !.todo = @ \ {t}]    \* no longer waiting
  /\ UNCHANGED <<hist, writes, pruned, log, nextPos, pend, gauge, leaf, ghead, sg, bg,
                 nextGen, trunc, truncGen, vgv, passed, rpage, gcPlan, crashes, truncs, refreshes>>

\* A group task commits. regolith validates its reads: h/vg/ always, the
\* head keys unless the bug skips them. On a conflict it runs again (or, with
\* the bug, is dropped). On success each generation's row is written; a row
\* that did not change writes nothing.
TaskCommit(o) ==
  /\ o \in open                                \* a task that has read
  /\ LET ok == /\ vgv = o.vg                   \* the generation key did not move
               /\ ValidateHead => \A G \in o.tg : ghead[G][o.k] = o.gh[G]   \* nor the heads
         changed(G) == G \in o.tg /\ o.lrows[G] /= leaf[G][o.k]   \* a group version that moves
     IN IF ok
        THEN /\ leaf' = [G \in Gens |-> IF changed(G) THEN [leaf[G] EXCEPT ![o.k] = o.lrows[G]]
                                        ELSE leaf[G]]  \* the new group versions
             /\ ghead' = [G \in Gens |-> IF changed(G) THEN [ghead[G] EXCEPT ![o.k] = @ + 1]
                                         ELSE ghead[G]]   \* their head keys move
             /\ UNCHANGED page
        ELSE /\ page' = IF Rerun                \* the conflict: run again
                        THEN [page EXCEPT !.todo = @ \cup {[k |-> o.k, docs |-> o.docs]}]
                        ELSE page              \* the bug: the work is dropped
             /\ UNCHANGED <<leaf, ghead>>
  /\ open' = open \ {o}                        \* the attempt is over
  /\ UNCHANGED <<hist, writes, pruned, log, nextPos, pend, gauge, sg, bg, nextGen, trunc,
                 truncGen, vgv, passed, rpage, gcPlan, crashes, truncs, refreshes>>

\* Every group of the page committed: the page's notes are removed (a blind
\* delete of the planned positions), and the gauge drops by as many.
PageDone ==
  /\ page.on /\ page.todo = {} /\ open = {}   \* all its groups committed
  /\ LET gone == {n \in log : n.pos \in page.notes}  \* the planned notes still there
     IN /\ log' = log \ gone                   \* removed only now
        /\ gauge' = IF RemoveAt = "Commit" /\ ~GaugeAtPlan
                    THEN gauge - Cardinality(gone) ELSE gauge
  /\ page' = NoPage                            \* the drain is idle again
  /\ UNCHANGED <<hist, writes, pruned, nextPos, pend, leaf, ghead, sg, bg, nextGen, trunc,
                 truncGen, vgv, passed, rpage, open, gcPlan, crashes, truncs, refreshes>>

\* A view truncate: in one transaction with h/vg/, a new empty generation
\* serves, any building one is abandoned, and the view is marked truncated.
Truncate ==
  /\ truncs < MaxTruncates                     \* a truncate is left to happen
  /\ sg' = nextGen /\ truncGen' = nextGen      \* the empty generation serves
  /\ nextGen' = nextGen + 1                    \* its id is used
  /\ bg' = 0 /\ passed' = {}                   \* a running build is abandoned
  /\ trunc' = TRUE                             \* marked truncated
  /\ vgv' = vgv + 1                            \* h/vg/ is written
  /\ truncs' = truncs + 1                      \* counted
  /\ UNCHANGED <<hist, writes, pruned, log, nextPos, pend, gauge, leaf, ghead, rpage,
                 page, open, gcPlan, crashes, refreshes>>

\* A refresh starts a build in a new generation, written into h/vg/.
RefreshStart ==
  /\ refreshes < MaxRefreshes /\ bg = 0        \* a refresh is left, none is building
  /\ bg' = nextGen /\ nextGen' = nextGen + 1   \* the building generation
  /\ passed' = {}                              \* no group built yet
  /\ vgv' = vgv + 1                            \* h/vg/ is written
  /\ refreshes' = refreshes + 1                \* counted
  /\ UNCHANGED <<hist, writes, pruned, log, nextPos, pend, gauge, leaf, ghead, sg, trunc,
                 truncGen, rpage, page, open, gcPlan, crashes, truncs>>

\* A rebuild page reads one group's sources on its snapshot, with h/vg/ and
\* the group head key.
RebuildBegin(k) ==
  /\ bg > 0 /\ ~rpage.on /\ k \notin passed   \* a group the build has not written
  /\ rpage' = [on |-> TRUE, k |-> k, gen |-> bg, lrow |-> RebuildRow(k), gh |-> ghead[bg][k], vg |-> vgv,
               hs |-> [d \in Docs |-> Tip(d)],       \* the source heads it read
               was |-> [d \in Docs |-> Cur(d).g]]   \* and their groups, kept in memory, so GC cannot take them
  /\ UNCHANGED <<hist, writes, pruned, log, nextPos, pend, gauge, leaf, ghead, sg, bg,
                 nextGen, trunc, truncGen, vgv, passed, page, open, gcPlan, crashes,
                 truncs, refreshes>>

\* The rebuild page commits, or aborts and is begun again. It validates h/vg/
\* (#3647); the two switches add the group head key it writes and the
\* sources of its group (a validated scan of the group's range: a document
\* that was or now is in the group and changed since the snapshot).
\* The head key alone is no guard. When a document moves out of k after the
\* page read it, the drain's task for k finds the building generation's row
\* empty already and has nothing to write there, so no head moves, and the page
\* would put the document back into k. (A changed read field is different: the
\* task writes the row, the head moves, and the page aborts.)
\* What the page read it holds in memory. GC may delete such a version before
\* the commit, but GC only takes a version that is no longer the head, so the
\* source check below then aborts the page.
RebuildCommit ==
  /\ rpage.on                           \* a page in flight
  /\ LET ok == /\ vgv = rpage.vg               \* still the building generation
               /\ RebuildValidatesHead => ghead[rpage.gen][rpage.k] = rpage.gh   \* head unmoved
               /\ RebuildValidatesSources =>                                     \* sources unmoved
                    \A d \in Docs : (rpage.was[d] = rpage.k \/ Cur(d).g = rpage.k)
                                     => Tip(d) = rpage.hs[d]
     IN IF ok
        THEN /\ leaf' = [leaf EXCEPT ![rpage.gen][rpage.k] = rpage.lrow]   \* the full group
             /\ ghead' = [ghead EXCEPT ![rpage.gen][rpage.k] = @ + 1]   \* its head moves
             /\ passed' = passed \cup {rpage.k}                         \* progress
        ELSE UNCHANGED <<leaf, ghead, passed>>  \* the conflict: begin again
  /\ rpage' = NoRPage                           \* the page is over
  /\ UNCHANGED <<hist, writes, pruned, log, nextPos, pend, gauge, sg, bg, nextGen, trunc,
                 truncGen, vgv, page, open, gcPlan, crashes, truncs, refreshes>>

\* The build has written every group: one write of h/vg/ makes it serve and
\* clears the truncated mark.
Switch ==
  /\ bg > 0 /\ passed = Groups /\ ~rpage.on   \* the build is complete
  /\ sg' = bg /\ bg' = 0 /\ passed' = {}       \* it serves; nothing builds
  /\ trunc' = FALSE                            \* the truncation ends
  /\ vgv' = vgv + 1                            \* h/vg/ is written
  /\ UNCHANGED <<hist, writes, pruned, log, nextPos, pend, gauge, leaf, ghead, nextGen,
                 truncGen, rpage, page, open, gcPlan, crashes, truncs, refreshes>>

\* GC plans, on a snapshot, to delete an old version of d that is not the
\* head and that no owed note names, unless the view has PreserveHistory:
\* then it is a consumer that lets nothing go, and GC plans nothing.
GcPlan(d, v) ==
  /\ Gc /\ gcPlan = {}                     \* GC runs and is idle
  /\ v \in 1..(Tip(d) - 1) /\ v \notin pruned[d]  \* an old version still held
  /\ hist[d][v].p /= "absent"                    \* a real one, not the stand-in
  /\ GcHonoursNotes => ~\E n \in log : n.doc = d /\ n.prev = v   \* no note names it
  /\ GcHonoursRetention => ~preserve             \* no PreserveHistory consumer holds it back
  /\ gcPlan' = {<<d, v, preserve>>}              \* the planned delete, and the setting it saw
  /\ UNCHANGED <<hist, writes, pruned, log, nextPos, pend, gauge, leaf, ghead, sg, bg,
                 nextGen, trunc, truncGen, vgv, passed, rpage, page, open, crashes,
                 truncs, refreshes>>

\* GC commits its delete, however much ran since it planned.
GcCommit ==
  /\ gcPlan /= {}                          \* a planned delete
  /\ pruned' = [pruned EXCEPT ![(CHOOSE p \in gcPlan : TRUE)[1]] = @ \cup {(CHOOSE p \in gcPlan : TRUE)[2]}]   \* the version is gone
  /\ gcPlan' = {}                          \* GC is idle
  /\ UNCHANGED <<hist, writes, log, nextPos, pend, gauge, leaf, ghead, sg, bg, nextGen,
                 trunc, truncGen, vgv, passed, rpage, page, open, crashes, truncs, refreshes>>

\* The node crashes and reopens: whatever was held only in memory is gone
\* (the drain's page and tasks, a rebuild page, GC's plan, unwritten notes);
\* everything committed stays.
Crash ==
  /\ crashes < MaxCrashes                      \* a crash is left
  /\ page' = NoPage /\ open' = {}              \* the drain forgets its page
  /\ rpage' = NoRPage /\ gcPlan' = {}       \* the rebuild page and GC's plan go
  /\ pend' = {}                                \* notes not yet written are lost
  /\ crashes' = crashes + 1                    \* counted
  /\ UNCHANGED <<hist, writes, pruned, log, nextPos, gauge, leaf, ghead, sg, bg, nextGen,
                 trunc, truncGen, vgv, passed, truncs, refreshes>>

\* The view's retention setting changes to PreserveHistory, once, when the
\* configuration lets it; nothing else changes.
SetPreserve ==
  /\ Retention = "Switch" /\ ~preserve             \* allowed, and not yet
  /\ preserve' = TRUE                               \* the setting changes

\* One of the view's own steps, with the retention setting left as it is.
Kept(A) == A /\ UNCHANGED preserve

\* The view's own steps.
Steps ==
  \/ \E d \in Docs, kind \in WriteKinds : Write(d, kind)
  \/ \E n \in pend : AppendPending(n)
  \/ Plan
  \/ \E t \in page.todo : TaskBegin(t)
  \/ \E o \in open : TaskCommit(o)
  \/ PageDone
  \/ Truncate
  \/ RefreshStart
  \/ \E k \in Groups : RebuildBegin(k)
  \/ RebuildCommit
  \/ Switch
  \/ \E d \in Docs, v \in 1..(MaxWrites + 1) : GcPlan(d, v)
  \/ GcCommit
  \/ Crash


\* Any one step happens next: one of the view's own steps, leaving the
\* setting alone, or the setting changing, leaving everything else alone.
Next ==
  \/ Kept(Steps)
  \/ /\ SetPreserve
     /\ UNCHANGED <<hist, writes, pruned, log, nextPos, pend, gauge, leaf, ghead, sg, bg,
                    nextGen, trunc, truncGen, vgv, passed, rpage, page, open, gcPlan,
                    crashes, truncs, refreshes>>

\* Start in Init and take any steps.
Spec == Init /\ [][Next]_vars

\* The drain, the rebuild and late notes keep going while they can: no step
\* that can run waits forever. Writes, truncates, GC and crashes are not
\* forced, so the writers may stop.
Fairness ==
  /\ WF_vars(Kept(\E n \in pend : AppendPending(n)))  \* a late note lands
  /\ WF_vars(Kept(Plan))                              \* owed notes get planned
  /\ WF_vars(Kept(\E t \in page.todo : TaskBegin(t))) \* waiting tasks start
  /\ WF_vars(Kept(\E o \in open : TaskCommit(o)))     \* started tasks finish
  /\ WF_vars(Kept(PageDone))                          \* a finished page is closed
  /\ WF_vars(Kept(\E k \in Groups : RebuildBegin(k))) \* the rebuild moves on
  /\ WF_vars(Kept(RebuildCommit))                     \* its page finishes
  /\ WF_vars(Kept(Switch))                            \* a complete build serves

\* The same, under fairness, for the liveness property.
LiveSpec == Spec /\ Fairness

\* Nothing is owed and nothing runs: no note in the log or still to come, no
\* drain page, no group task, no build.
Quiescent ==
  /\ log = {} /\ pend = {}                     \* nothing owed
  /\ ~page.on /\ open = {}                \* the drain is idle
  /\ bg = 0 /\ ~rpage.on                  \* no build runs

\* The version a leaf names.
LeafVer(x) == IF LeafKind = "ReadHeads" THEN x - 1000 ELSE x - 100

\* At rest, the serving generation is what a full rebuild over the current
\* sources would give: each document is a member of exactly its current group, at
\* a version whose read fields, deleted status and filter result are its current
\* ones, so a deleted or filtered-out one shows no output; a truncated view is
\* empty. A lost change shows here.
INV_RebuildEquivalentAtRest ==
  Quiescent =>
    IF trunc
    THEN \A k \in Groups : leaf[sg][k] = EmptyRow          \* truncated: nothing served
    ELSE \A k \in Groups, d \in Docs :
           /\ (leaf[sg][k][d] > 0) = (Cur(d).g = k)       \* member exactly of its group
           /\ leaf[sg][k][d] > 0 =>                        \* same output: value and standing
                LET v == hist[d][LeafVer(leaf[sg][k][d])] IN v.r = Cur(d).r /\ v.p = Cur(d).p

\* At rest, no document is in two groups, or in none unless the view skips it or
\* it was never created. A deleted or filtered-out one is still in its one group.
INV_OneGroupAtRest ==
  Quiescent /\ ~trunc =>
    \A d \in Docs : Cardinality({k \in Groups : leaf[sg][k][d] > 0})
                      = IF Cur(d).g = NoGroup THEN 0 ELSE 1

\* At rest, each group's member tree (its leaves, so its root) is exactly
\* the one a full rebuild over the current sources would write, however
\* many edits the read-field skip skipped.
INV_RootMatchesRebuildAtRest ==
  Quiescent /\ ~trunc => \A k \in Groups : leaf[sg][k] = FullLeafRow(k)

\* A view with PreserveHistory keeps all of its sources' history: GC deletes
\* nothing from them, and a GC run never plans a delete while the setting holds.
INV_HistoryKept ==
  /\ Retention = "PreserveHistory" => \A d \in Docs : pruned[d] = {}  \* nothing deleted
  /\ \A p \in gcPlan : ~p[3]       \* and no run plans a delete while the setting holds

\* GC never deletes a version an owed note names.
INV_NotePinned == \A n \in log : n.prev \notin pruned[n.doc]

\* The gauge always equals the number of notes still owed.
INV_Gauge == gauge = Cardinality(log)

\* Once the writers stop, everything owed is drained and every build ends:
\* with INV_RebuildEquivalentAtRest, every source change is eventually
\* reflected in the view.
PROP_Quiesces == <>[]Quiescent

\* The empty generation a truncate made stays empty: the drain never brings
\* output back into it.
INV_TruncatedGenEmpty ==
  truncGen > 0 => \A k \in Groups : leaf[truncGen][k] = EmptyRow
====
