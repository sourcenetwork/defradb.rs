---- MODULE ViewGeneration ----
\* The story. A node keeps a materialized view's output in "generations". A
\* generation is one full build of the view: its group head keys, member
\* lists, position keys, entry count and split count all sit under one
\* generation short ID. One local record per view, the key h/vg/[view], says
\* which generation is served to queries, which one is being built (if any),
\* and whether the view was truncated.
\*
\* Who acts:
\*   - a user, who activates a view definition, refreshes the view, truncates
\*     it, or changes its storage (Dagless, OnDemand, Materialized);
\*     a refresh's caller may also stop waiting when its deadline passes;
\*   - source writes, each leaving an owed note for the view;
\*   - the drain, which turns owed notes into view writes, after the source
\*     write has committed;
\*   - one build job per generation being built, writing a page at a time and
\*     finally switching the view to serve its generation;
\*   - the sweep, which removes the local keys of generations nobody serves or
\*     builds any more.
\* Each of them commits its own transactions, and they interleave freely. A
\* build page, a switch and a drain read h/vg/ with a validated get when their
\* transaction starts; if anyone changes h/vg/ before they commit, regolith
\* aborts them and they run again on the new value.
\*
\* What can happen: the latest activation wins (a node serving A and building
\* B told to activate C abandons B and builds C in a new generation, or builds
\* nothing when C is A); a refresh joins a running build of the active
\* definition, except on an All-scope view, which has no incremental
\* maintenance and so queues exactly one follow-up build instead; a build that
\* completes becomes the served generation in one write; a build that fails
\* leaves the served generation as it was; truncating the view switches it to a
\* new, empty, served generation with the truncated mark; changing the storage
\* to another stored form, plain rows (Dagless) or blocks with a tree
\* (Materialized), starts a build in that form, and a change to OnDemand clears
\* the truncated mark, so the view runs live at once; the REFRESH_DATASTORE action
\* record of a build lives exactly as long as the build runs, or, when the build
\* fails, turns ERRORED and stays until the view's next build starts, or until a
\* request settles the view with no build: activating the definition already
\* served, a truncate, or a change to OnDemand.
\*
\* Each version of the view has a storage setting of its own, and the active
\* version's is the one that counts. Patching an inactive version's only saves
\* it. So an activation can change the definition and the storage at once, and it
\* goes by the version it activates: one stored OnDemand runs live at once, with
\* no build, and what was stored is swept; a stored one is built, and until then
\* (one whose form was patched while it was inactive is built again, though its
\* definition is served already) queries read the served generation or, when the version before stored nothing,
\* run live under the new definition.
\* The key h/vg/ remembers that such a view still runs live, until a build of it
\* completes or a truncate empties it: "nothing served" alone does not say so,
\* as a new view has nothing served either, and returns nothing.
\*
\* An action record's key names the view and the definition its build is of, not
\* the generation. So a new build of the same definition writes over a failed
\* build's record, while a build of another definition has a key of its own, and
\* must delete the old one too. And sweeping a generation never touches a record.
\* Two builds of one definition would share one record, so the records cannot show
\* that two builds run: the model counts running builds by their jobs instead.
\*
\* A refresh waits for one build and returns that build's result: success when the
\* build is served, the build's error when it fails, an error when it is abandoned,
\* and its own deadline's error when it stops waiting first. One waiting for a
\* queued follow-up gets the follow-up's result, never that of the build before it.
\* The action record cannot stand in for this, as the next build replaces it.
\*
\* A build can also end with its own definition still the one to serve: the user
\* deactivates the version being built and activates it again, or one transaction
\* activates another definition and then this one. Leaving the definition ended its
\* build for good, so coming back to it starts a new one, though h/vg/ still names
\* the ended build until then. Activating a version that is active all along is not
\* this: its build runs on.
\*
\* What must never happen: a query sees a generation that is half built, or
\* one that was abandoned; the sweep removes the served or the building
\* generation; anyone writes into a generation after the sweep removed it; two
\* builds of one view run at once, or more than one follow-up waits; a
\* truncated view serves anything but an empty generation; a change the drain
\* took is missing from the served generation; an activation leaves the view
\* on an old definition waiting for a build that never comes, h/vg/ naming one that
\* nothing runs any more included, or with nothing to
\* serve and nothing on its way; a view that ran live turns empty while its first
\* stored output is built, or a new view shows live output before its first build
\* completes; an All-scope refresh returns
\* output older than the sources were when it was called; a refresh reports success
\* for a build that failed or was abandoned, or the result of a build it did not
\* wait for; an action record
\* says IN_PROGRESS for a build that no longer runs; an error is listed for
\* anything but the view's last build, or a failure is not listed. And, given fairness, after
\* the last user request the node serves the last activated definition.
\*
\* Generation short IDs are never reused in the code (Db::allocate is
\* monotonic). The model keeps a small pool of generation slots instead, and
\* hands a slot out again only once the sweep removed it and nothing (no job,
\* no waiting refresh, no open transaction, not h/vg/) still names it.
\* Nothing can then tell a reused slot from a fresh ID, and the pool keeps the
\* state space finite even when refreshes never stop.
\*
\* Source truncate is not an action here: it appends no notes and leaves
\* h/vg/ and every generation as they were, so for this model it is a step
\* that changes nothing.
\*
\* Code it models (planned code is marked so; the rest exists today and changes):
\*   crates/database/db/src/view/ops.rs              DB::refresh_views (refresh)
\*   crates/database/db/src/view/builds.rs           DB::build_views (follow-up and join, through
\*                                                  crates/database/views/src/queue.rs BuildQueue),
\*                                                  DB::build_owed_views, DB::owed_view_builds and
\*                                                  crates/database/views/src/generation/build.rs owes_build
\*                                                  (the build an activation or a storage change owes;
\*                                                  BuildQueue::abandon_fenced ends the build it fenced;
\*                                                  at a restart, a committed build record no batch owns
\*                                                  owes its build too, which ViewTxnBuildStart's
\*                                                  Restart models, not this one). BuildQueue::enter
\*                                                  is one atomic step here: it decides inside its
\*                                                  slot swap and builds its Turn after the swap lands,
\*                                                  so a rerun of the swap has no side effect. No model
\*                                                  checks the slot protocol at the swap level.
\*   crates/database/db/src/view/paged.rs            DB::paged_refresh (a build a page per
\*                                                  transaction, then the switch)
\*   crates/database/db/src/txn/registry/views.rs    add_view_attempt, refresh_views_in_txn (a build
\*                                                  starts after the commit, ViewTxnBuildStart)
\*   crates/database/db/src/collection/ops/version.rs DB::set_active_collection_version (activation)
\*   crates/database/db/src/collection/ops/truncate/mod.rs truncate (view truncate)
\*   crates/database/db/src/definition/patch/mod.rs  patch_collection (a change of ViewStorage)
\*   crates/database/db/src/database/action.rs       register_action_with_subject, complete_action,
\*                                                  fail_action (the REFRESH_DATASTORE record)
\*   crates/database/views/src/generation/record.rs  GenerationRecord, read_record (h/vg/)
\*   crates/database/views/src/generation/build.rs   start_build, write_page, complete_build,
\*                                                  fail_build, activate, abandon_build, truncate
\*                                                  An activation commits before the build it owes
\*                                                  starts, and is one step with that start here. The
\*                                                  record's build_owed mark carries "truncated, and
\*                                                  activated since" from the one to the other.
\*   crates/database/views/src/generation/sweep.rs   sweep_page (the sweep: one page of rows of
\*                                                  generations h/vg/ does not name, read validated)
\*   crates/database/db/src/view/sweep.rs            ViewSweepDrive (the sweep as owed work: at open,
\*                                                  on every maintenance sweep, after each switch)
\*   planned: db::view::maintenance::drain  drain_view_notes
EXTENDS Naturals, Integers, FiniteSets

CONSTANTS
  Defs,          \* the view definitions a user can activate
  Def0,          \* the definition active when the view is created
  G,             \* how many generation slots the model has
  P,             \* how many pages a full build writes
  MaxWrites,     \* how many source writes can happen in a run
  Callers,       \* the users who may call refresh
  Scope,         \* "Incremental": the view is maintained after every write | "All": only refresh changes it
  Refreshes,     \* how many refresh calls may happen, when they do not go on without end
  Endless,       \* "On": callers refresh again and again without end | "Off": Refreshes bounds them
  Activations,   \* how many activations may happen
  Truncates,     \* how many view truncates may happen
  StoreChanges,  \* how many changes of view storage may happen
  Fails,         \* how many builds may fail
  PageCheck,     \* "On": a build page validates its read of h/vg/ | "Off": it writes on a stale read
  SwitchCheck,   \* "On": the switch validates its read of h/vg/ | "Off": it switches on a stale read
  DrainCheck,    \* "On": the drain validates its read of h/vg/ | "Off": it writes on a stale read
  DrainTargets,  \* "Both": the drain writes the served and the building generation | "ServingOnly": only the served one
  SweepGuard,    \* "ServingAndBuilding": the sweep spares both | "ServingOnly": it spares only the served one
  SweepCounters, \* "On": the sweep removes the entry and split counts too | "Off": it leaves both behind | "EntryOnly": it leaves only the split count behind
  OnRefresh,     \* "Join": a refresh joins a running build | "SecondBuild": it starts another beside it | "Restart": it abandons it and starts over
  AllRefresh,    \* "Queue": an All-scope refresh during a build queues one follow-up | "Join": it joins like any other
  Mark,          \* "Complete": the truncated mark clears when the next build completes | "Start": when it starts | "Never": it stays
  TruncDrain,    \* "BuildingOnly": while truncated the drain still writes the building generation | "Discard": it drops every note
  DropRecord,    \* "On": an abandoned build's action record is deleted | "Off": it is left behind
  ClearFailed,   \* "On": a build's start, and a request that needs no build, delete any failed record of the view | "SameKey": a start only writes over its own definition's | "StartsOnly": a request that needs no build leaves it
  SwitchWhen,    \* "AllPages": a build switches once every page is written | "AnyPage": once any page is
  RefreshResult, \* "Own": a refresh returns its own build's result | "FailedOk": a failed build's waiters are told it succeeded | "AbandonedOk": an abandoned build's are | "TimeoutOk": a caller whose deadline passed is | "FollowUpEarly": one waiting for the follow-up gets the running build's result
  ActivateStorage, \* "New": an activation goes by the storage of the version activated | "Old": by that of the version it replaces
  InactivePatch, \* "SaveOnly": patching an inactive version's storage only saves it | "Applies": it acts on the served view at once
  TreeStorage,   \* "Materialized": a new generation gets a tree only under Materialized | "Every": under any storage
  PatchMark,     \* "Clear": patching the active version to OnDemand clears the truncated mark | "Keep": it stays
  Owes,          \* "Definition": an activation owes a build unless its own definition is being built, or is served in the form its storage asks for and not truncated | "AnyForm" (bug): neither an activation nor a patch looks at the form | "NoneRuns" (bug): it owes none while any build runs | "NotServed" (bug): it owes none once its definition is served, truncated or not
  LiveUntil,     \* "Built": a view that ran live goes on until its first stored output is built | "PatchDrops": a patch to a stored setting ends it at once | "ActivateDrops": an activation does | "Always": every view with nothing served runs live
  Reactivation   \* "Off": no version is left and come back to | "Builds": the user may leave the active definition and come back to it, which ends its build and starts another | "KeepsBuild" (bug): coming back takes the ended build, which h/vg/ still names, for a running one, and starts none

\* A slot number for "no generation".
None == 0
\* The generation slots.
Gens == 1..G
\* The three storage settings a node can choose for the view.
Storages == {"Dagless", "OnDemand", "Materialized"}
\* A transaction that has not read h/vg/ yet holds this instead of a read.
NoSnap == [s |-> -1, b |-> -1, t |-> FALSE, o |-> FALSE, l |-> FALSE]
\* A waiting refresh names this instead of a generation while it waits for the queued follow-up.
FollowUp == -1

\* Every constant takes one of its allowed values.
ASSUME Def0 \in Defs
\* Three slots at least: a queued follow-up takes its slot in the transaction that ends the running
\* build, while the served and the running generation still hold one each. The code allocates a fresh
\* ID there and never waits for one, so with two slots the model would stop where the code does not.
ASSUME G \in Nat /\ G >= 3
ASSUME P \in Nat /\ P >= 1
ASSUME MaxWrites \in Nat
ASSUME Scope \in {"Incremental", "All"}
ASSUME Refreshes \in Nat /\ Endless \in {"On", "Off"}
ASSUME {Activations, Truncates, StoreChanges, Fails} \subseteq Nat
ASSUME PageCheck \in {"On", "Off"} /\ SwitchCheck \in {"On", "Off"} /\ DrainCheck \in {"On", "Off"}
ASSUME DrainTargets \in {"Both", "ServingOnly"}
ASSUME SweepGuard \in {"ServingAndBuilding", "ServingOnly"}
ASSUME SweepCounters \in {"On", "Off", "EntryOnly"}
ASSUME RefreshResult \in {"Own", "FailedOk", "AbandonedOk", "TimeoutOk", "FollowUpEarly"}
ASSUME OnRefresh \in {"Join", "SecondBuild", "Restart"}
ASSUME AllRefresh \in {"Queue", "Join"}
ASSUME Mark \in {"Complete", "Start", "Never"}
ASSUME TruncDrain \in {"BuildingOnly", "Discard"}
ASSUME DropRecord \in {"On", "Off"}
ASSUME ClearFailed \in {"On", "SameKey", "StartsOnly"}
ASSUME SwitchWhen \in {"AllPages", "AnyPage"}
ASSUME ActivateStorage \in {"New", "Old"}
ASSUME InactivePatch \in {"SaveOnly", "Applies"}
ASSUME TreeStorage \in {"Materialized", "Every"}
ASSUME PatchMark \in {"Clear", "Keep"}
ASSUME Owes \in {"Definition", "AnyForm", "NoneRuns", "NotServed"}
ASSUME LiveUntil \in {"Built", "PatchDrops", "ActivateDrops", "Always"}
ASSUME Reactivation \in {"Off", "Builds", "KeepsBuild"}

VARIABLES
  vg,          \* h/vg/: s the served generation, b the building one (None when neither), t the truncated mark,
               \* o whether that mark was set while the view was OnDemand,
               \* l whether the view, stored now, ran live before and still does until a build completes
  active,      \* the view definition the user activated last
  setting,     \* per definition: the storage this node's record of that view version has
  status,      \* per slot: "free" (unused), "live" (its keys may exist), "swept" (its keys were removed)
  gdef,        \* per slot: the definition the generation holds output of
  pages,       \* per slot: how many build pages have committed
  pos,         \* per slot: how many position keys the generation has
  cnt,         \* per slot: the entry count (h/vn/); -1 when the key is absent
  split,       \* per slot: the split count (h/vs/), a key of its own; -1 when it is absent. No group splits here, so a live one is 0
  level,       \* per slot: how many source writes the generation's output reflects
  record,      \* the definitions whose REFRESH_DATASTORE action record says IN_PROGRESS: its key names a definition, not a slot
  errored,     \* the definitions whose action record says ERRORED, under the same keys
  job,         \* per slot: "run" while a build job for it runs, "none" otherwise
  jsnap,       \* per slot: the h/vg/ value the job's open transaction read, or NoSnap
  jkind,       \* per slot: what the job's open transaction will do: "page" or "switch"
  dsnap,       \* the h/vg/ value the drain's open transaction read, or NoSnap
  dsrc,        \* how many source writes the drain's open transaction took notes for
  src,         \* how many source writes have committed
  drained,     \* how many source writes the drain has taken (their notes are gone)
  queued,      \* whether an All-scope follow-up build waits for the running one
  cstate,      \* per caller: "idle" (never called), "wait" (its refresh has not returned), or what its last
               \* refresh returned: "ok", or one of the errors "failed", "abandoned" and "timeout"
  cgen,        \* per caller: the slot its refresh waits for, or FollowUp
  callAt,      \* per caller: how many source writes had committed when it called refresh
  treeLive,    \* the slots whose persisted view-level tree root is live
  abandoned,   \* ghost: slots whose build was abandoned (by activation, truncate, storage change or restart)
  truncGen,    \* ghost: slots made empty by a view truncate
  lastFailed,  \* ghost: the last build that ended, failed, and nothing started or settled the view since
  staleReturn, \* ghost: some All-scope refresh returned output older than its call
  actLeft,     \* activations left to make
  truncLeft,   \* truncates left to make
  storeLeft,   \* storage changes left to make
  failLeft,    \* build failures left to happen
  refLeft      \* refresh calls left to make (ignored when Endless is On)

\* Every variable, for stuttering and fairness.
vars == <<vg, active, setting, status, gdef, pages, pos, cnt, split, level, record, job, jsnap, jkind,
          dsnap, dsrc, src, drained, queued, cstate, cgen, callAt, treeLive, abandoned, truncGen,
          lastFailed, errored, staleReturn, actLeft, truncLeft, storeLeft, failLeft, refLeft>>

\* What each variable may hold.
TypeOK ==
  \* h/vg/ names slots or None, and a truthful mark.
  /\ vg \in [s : 0..G, b : 0..G, t : BOOLEAN, o : BOOLEAN, l : BOOLEAN]
  \* The active definition is one of the definitions.
  /\ active \in Defs
  \* Each version's storage is one of the three settings.
  /\ setting \in [Defs -> Storages]
  \* Each slot has a status.
  /\ status \in [Gens -> {"free", "live", "swept"}]
  \* Each slot holds output of a definition, or of none.
  /\ gdef \in [Gens -> Defs \cup {"none"}]
  \* Pages, positions and levels are small counts.
  /\ pages \in [Gens -> 0..P] /\ pos \in [Gens -> Nat] /\ level \in [Gens -> 0..MaxWrites]
  \* A counter is a count, or -1 when its key is absent.
  /\ cnt \in [Gens -> Int]
  \* The same for the split count, which is never above zero here.
  /\ split \in [Gens -> {-1, 0}]
  \* Records name definitions.
  /\ record \subseteq Defs
  \* Failed ones too.
  /\ errored \subseteq Defs
  \* A job runs or does not.
  /\ job \in [Gens -> {"run", "none"}]
  \* Callers wait, or not, and then hold what they were told.
  /\ cstate \in [Callers -> {"idle", "wait", "ok", "failed", "abandoned", "timeout"}]

\* The slots nothing uses, ready to be handed out.
FreeGens == {g \in Gens : status[g] = "free"}
\* The free slot the next allocation hands out: the lowest, so runs are reproducible.
Alloc == CHOOSE g \in FreeGens : \A h \in FreeGens : g <= h
\* Whether a refresh call is still allowed.
CanRefresh == Endless = "On" \/ refLeft > 0
\* Use one refresh call from the budget, unless the budget is endless.
UseRefresh == refLeft' = IF Endless = "On" THEN refLeft ELSE refLeft - 1
\* The storage that counts now: the active version's. An inactive version's waits until it is activated.
storage == setting[active]
\* Whether this view gets owed notes at all: only a stored, incrementally maintained view does.
Noted == Scope = "Incremental" /\ storage # "OnDemand"
\* Whether a view that turns stored now goes on running live: it did so until now and is not truncated.
StaysLive == ~vg.t /\ (vg.l \/ storage = "OnDemand")
\* What a query of the view returns now: nothing, the served generation, or its query run live.
Answer == IF vg.t THEN "nothing"
          ELSE IF storage = "OnDemand" THEN "live"
          ELSE IF vg.s # None THEN "stored"
          ELSE IF vg.l \/ LiveUntil = "Always" THEN "live"
          ELSE "nothing"
\* The slots that are generations of h/vg/ value v, None left out.
Named(v) == {v.s, v.b} \ {None}

\* The view is created: its first build starts at once, in slot 1, under Def0.
Init ==
  \* Nothing served yet; slot 1 is building; not truncated.
  /\ vg = [s |-> None, b |-> 1, t |-> FALSE, o |-> FALSE, l |-> FALSE]
  \* The first definition is active.
  /\ active = Def0
  \* Every version starts Materialized; a Dagless one differs only in keeping no tree.
  /\ setting = [d \in Defs |-> "Materialized"]
  \* Slot 1 is in use; the rest are free.
  /\ status = [g \in Gens |-> IF g = 1 THEN "live" ELSE "free"]
  \* Slot 1 builds Def0.
  /\ gdef = [g \in Gens |-> IF g = 1 THEN Def0 ELSE "none"]
  \* No pages yet anywhere.
  /\ pages = [g \in Gens |-> 0]
  \* No position keys yet anywhere.
  /\ pos = [g \in Gens |-> 0]
  \* Slot 1's counters start at zero; free slots have none.
  /\ cnt = [g \in Gens |-> IF g = 1 THEN 0 ELSE -1]
  /\ split = [g \in Gens |-> IF g = 1 THEN 0 ELSE -1]
  \* Nothing written yet, so every level is zero.
  /\ level = [g \in Gens |-> 0]
  \* The first build writes its action record.
  /\ record = {Def0}
  \* The first build's job runs.
  /\ job = [g \in Gens |-> IF g = 1 THEN "run" ELSE "none"]
  \* No job has a transaction open.
  /\ jsnap = [g \in Gens |-> NoSnap]
  \* The kind of an unopened transaction does not matter; say page.
  /\ jkind = [g \in Gens |-> "page"]
  \* The drain has no transaction open.
  /\ dsnap = NoSnap
  \* And has taken no notes.
  /\ dsrc = 0
  \* No source writes yet.
  /\ src = 0
  \* Nothing drained yet.
  /\ drained = 0
  \* No follow-up waits.
  /\ queued = FALSE
  \* Every caller is idle.
  /\ cstate = [c \in Callers |-> "idle"]
  \* And waits for nothing.
  /\ cgen = [c \in Callers |-> None]
  \* And has not called.
  /\ callAt = [c \in Callers |-> 0]
  \* The building slot's tree is live, as the storage is Materialized.
  /\ treeLive = {1}
  \* Nothing abandoned yet.
  /\ abandoned = {}
  \* Nothing truncated yet.
  /\ truncGen = {}
  \* No build has failed.
  /\ lastFailed = FALSE
  \* So no record says ERRORED.
  /\ errored = {}
  \* No refresh has returned stale output.
  /\ staleReturn = FALSE
  \* The user's budgets.
  /\ actLeft = Activations /\ truncLeft = Truncates /\ storeLeft = StoreChanges
  \* How many builds may fail, and how many refreshes may be called.
  /\ failLeft = Fails /\ refLeft = IF Endless = "On" THEN 0 ELSE Refreshes

\* ---------------------------------------------------------------------------
\* Helpers that compute a slot table after one slot starts or stops.

\* Slot n (if any) becomes a live generation.
StatusBorn(n) == [h \in Gens |-> IF h = n THEN "live" ELSE status[h]]
\* Slot n (if any) holds definition d.
GdefBorn(n, d) == [h \in Gens |-> IF h = n THEN d ELSE gdef[h]]
\* Slot n's (if any) entry count key is written at zero.
CntBorn(n) == [h \in Gens |-> IF h = n THEN 0 ELSE cnt[h]]
\* And so is its split count key.
SplitBorn(n) == [h \in Gens |-> IF h = n THEN 0 ELSE split[h]]
\* Slot n's (if any) build reads the sources as they are now.
LevelBorn(n) == [h \in Gens |-> IF h = n THEN src ELSE level[h]]
\* Slot n's (if any) job starts, and slot stop's (if any) job ends.
JobWith(stop, n) == [h \in Gens |-> IF h = n THEN "run" ELSE IF h = stop THEN "none" ELSE job[h]]
\* The records left once build old (if any) is abandoned: its own is deleted, or (the bug) left behind.
RecordDropped(old) == IF old # None /\ DropRecord = "On" THEN record \ {gdef[old]} ELSE record
\* The records after that when a build of definition d starts too: it writes the one with d's key, over
\* whatever that key held.
RecordStarted(old, d) == RecordDropped(old) \cup {d}
\* The records once build g has ended, and follow-up f (if any) of the active definition has started:
\* g's is deleted by its key, and f's has that same key.
RecordEnded(g, f) == (record \ {gdef[g]}) \cup (IF f = None THEN {} ELSE {active})
\* Failed records after a build of definition d starts: none. In the bug, the start only writes
\* over the record with its own key, so another definition's failure stays listed.
ErroredStarted(d) == IF ClearFailed = "SameKey" THEN errored \ {d} ELSE {}
\* Failed records after a request that leaves the view with no build: none, unless the bug leaves them.
ErroredSettled == IF ClearFailed = "StartsOnly" THEN errored ELSE {}
\* Whether caller c waits for build b, or for the follow-up queued behind it.
WaitsOn(c, b) == cstate[c] = "wait" /\ (cgen[c] = b \/ cgen[c] = FollowUp)
\* Callers after the build b (if any) is abandoned: its waiters and the follow-up's return an error.
\* In the bug they are told it succeeded.
CallersDropped(b) ==
  LET told == IF RefreshResult = "AbandonedOk" THEN "ok" ELSE "abandoned"
  IN [c \in Callers |-> IF b # None /\ WaitsOn(c, b) THEN told ELSE cstate[c]]
\* Callers after build g ends with result r: its own waiters return r, and those waiting for the
\* follow-up wait on. In the bug those return r too, though it is not their build's result.
CallersTold(g, r) ==
  [c \in Callers |-> IF \/ cstate[c] = "wait" /\ cgen[c] = g
                        \/ RefreshResult = "FollowUpEarly" /\ WaitsOn(c, g)
                     THEN r ELSE cstate[c]]
\* A caller whose refresh returned waits for nothing: the model forgets what it waited for and when
\* it called, so runs that differ only in that are one state. cstate' must be known already.
Forgotten(gens) ==
  \* Those still waiting keep the build they wait for, as gens has it;
  /\ cgen' = [c \in Callers |-> IF cstate'[c] = "wait" THEN gens[c] ELSE None]
  \* and when they called.
  /\ callAt' = [c \in Callers |-> IF cstate'[c] = "wait" THEN callAt[c] ELSE 0]
\* The abandoned set after build b (if any) is abandoned.
AbandonedWith(b) == IF b # None THEN abandoned \cup {b} ELSE abandoned
\* The live tree roots when slot keep stays and slot new starts: keep's tree stays as it is, and
\* new gets one when the active version is Materialized.
Trees(keep, new) == (treeLive \cap {keep}) \cup (IF storage = "Materialized" \/ TreeStorage = "Every" THEN {new} \ {None} ELSE {})
\* Whether slot g holds its output in the form storage st asks for: blocks with a tree under
\* Materialized, plain rows and no tree under Dagless. (In the bug nobody looks.)
Formed(g, st) == Owes = "AnyForm" \/ (g \in treeLive <=> st = "Materialized")

\* ---------------------------------------------------------------------------
\* Source writes.

\* A source write commits. It reads no view state; for a stored incremental
\* view it appends a note (the gap between src and drained). Otherwise nothing is owed.
SourceWrite ==
  \* Writes are bounded.
  /\ src < MaxWrites
  \* One more write.
  /\ src' = src + 1
  \* Without notes, nothing waits to be drained.
  /\ drained' = IF Noted THEN drained ELSE src + 1
  \* No view state changes.
  /\ UNCHANGED <<vg, active, setting, status, gdef, pages, pos, cnt, split, level, record, job, jsnap, jkind,
                 dsnap, dsrc, queued, cstate, cgen, callAt, treeLive, abandoned, truncGen,
                 lastFailed, errored, staleReturn, actLeft, truncLeft, storeLeft, failLeft, refLeft>>

\* ---------------------------------------------------------------------------
\* The drain: one transaction reads h/vg/ (validated) and the notes, then commits.

\* The drain opens a transaction: it reads h/vg/ and takes every note so far.
DrainRead ==
  \* Only a noted view has notes, and some are owed.
  /\ Noted /\ drained < src
  \* No transaction is open yet.
  /\ dsnap = NoSnap
  \* It reads h/vg/.
  /\ dsnap' = vg
  \* It takes the notes up to now.
  /\ dsrc' = src
  \* Nothing else changes yet.
  /\ UNCHANGED <<vg, active, setting, status, gdef, pages, pos, cnt, split, level, record, job, jsnap, jkind,
                 src, drained, queued, cstate, cgen, callAt, treeLive, abandoned, truncGen,
                 lastFailed, errored, staleReturn, actLeft, truncLeft, storeLeft, failLeft, refLeft>>

\* Where the drain's group versions go, by the h/vg/ value it read.
DrainInto(v) ==
  \* A truncated view: the served generation is the empty one and gets nothing;
  \* a building one (a refresh's) still gets the change, or, in the bug, nothing does.
  IF v.t THEN (IF TruncDrain = "BuildingOnly" THEN {v.b} \ {None} ELSE {})
  \* Otherwise both generations get it, or, in the bug, only the served one.
  ELSE IF DrainTargets = "Both" THEN Named(v) ELSE {v.s} \ {None}

\* The drain commits. If h/vg/ changed since its read, regolith aborts it.
DrainCommit ==
  \* A transaction is open.
  /\ dsnap # NoSnap
  /\ IF DrainCheck = "On" /\ vg # dsnap
       \* Aborted: the drain will read again.
       THEN /\ dsnap' = NoSnap
            /\ UNCHANGED <<pos, cnt, level, drained>>
       \* Committed: each target generation gets the group version.
       ELSE LET T == DrainInto(dsnap) IN
            \* The group's position key exists (at least one) in each target.
            /\ pos' = [h \in Gens |-> IF h \in T THEN (IF pos[h] = 0 THEN 1 ELSE pos[h]) ELSE pos[h]]
            \* The entry count follows the position keys in the same transaction.
            /\ cnt' = [h \in Gens |-> IF h \in T THEN pos'[h] ELSE cnt[h]]
            \* Each target now reflects the writes the notes named.
            /\ level' = [h \in Gens |-> IF h \in T /\ level[h] < dsrc THEN dsrc ELSE level[h]]
            \* The notes are gone.
            /\ drained' = IF drained < dsrc THEN dsrc ELSE drained
            \* The transaction is over.
            /\ dsnap' = NoSnap
  \* Nothing else changes.
  /\ UNCHANGED <<vg, active, setting, status, gdef, pages, split, record, job, jsnap, jkind, dsrc, src,
                 queued, cstate, cgen, callAt, treeLive, abandoned, truncGen, lastFailed, errored,
                 staleReturn, actLeft, truncLeft, storeLeft, failLeft, refLeft>>

\* ---------------------------------------------------------------------------
\* A build job: each step is a transaction that reads h/vg/ and later commits.

\* Whether build g may switch now.
Built(g) == IF SwitchWhen = "AllPages" THEN pages[g] = P ELSE pages[g] >= 1

\* The job opens a transaction. If h/vg/ no longer names g as building, the job ends.
JobRead(g) ==
  \* The job runs and has no transaction open.
  /\ job[g] = "run" /\ jsnap[g] = NoSnap
  /\ IF vg.b # g
       \* Its generation is no longer building: the paged job ends.
       THEN /\ job' = [job EXCEPT ![g] = "none"]
            /\ UNCHANGED <<jsnap, jkind>>
       \* Otherwise it reads h/vg/ and decides to write a page or to switch.
       ELSE /\ \E k \in {"page", "switch"} :
                 \* A page only while pages are left; a switch only once built.
                 /\ (k = "page" /\ pages[g] < P) \/ (k = "switch" /\ Built(g))
                 /\ jkind' = [jkind EXCEPT ![g] = k]
            /\ jsnap' = [jsnap EXCEPT ![g] = vg]
            /\ UNCHANGED job
  \* Nothing else changes.
  /\ UNCHANGED <<vg, active, setting, status, gdef, pages, pos, cnt, split, level, record, dsnap, dsrc,
                 src, drained, queued, cstate, cgen, callAt, treeLive, abandoned, truncGen,
                 lastFailed, errored, staleReturn, actLeft, truncLeft, storeLeft, failLeft, refLeft>>

\* A page commits: one more group of g's output, with its position key and entry count.
PageCommit(g) ==
  \* A page transaction is open.
  /\ jsnap[g] # NoSnap /\ jkind[g] = "page"
  /\ IF PageCheck = "On" /\ vg # jsnap[g]
       \* Aborted by a change of h/vg/: the job reads again.
       THEN UNCHANGED <<pages, pos, cnt>>
       \* Committed: one more page and position key, and the count to match.
       ELSE /\ pages' = [pages EXCEPT ![g] = pages[g] + 1]
            /\ pos' = [pos EXCEPT ![g] = IF pos[g] < pages[g] + 1 THEN pages[g] + 1 ELSE pos[g]]
            /\ cnt' = [cnt EXCEPT ![g] = pos'[g]]
  \* The transaction is over either way.
  /\ jsnap' = [jsnap EXCEPT ![g] = NoSnap]
  \* Nothing else changes.
  /\ UNCHANGED <<vg, active, setting, status, gdef, split, level, record, job, jkind, dsnap, dsrc, src,
                 drained, queued, cstate, cgen, callAt, treeLive, abandoned, truncGen, lastFailed, errored,
                 staleReturn, actLeft, truncLeft, storeLeft, failLeft, refLeft>>

\* The switch commits: in one write, g becomes served; a queued follow-up starts
\* in the same transaction; the action record goes; waiting refreshes return.
SwitchCommit(g) ==
  \* A switch transaction is open.
  /\ jsnap[g] # NoSnap /\ jkind[g] = "switch"
  /\ IF SwitchCheck = "On" /\ vg # jsnap[g]
       \* Aborted by a change of h/vg/: the job reads again.
       THEN /\ jsnap' = [jsnap EXCEPT ![g] = NoSnap]
            /\ UNCHANGED <<vg, status, gdef, cnt, split, level, record, job, queued, cstate, cgen,
                           callAt, treeLive, lastFailed, errored, staleReturn>>
       \* Committed, on what it read (in the bug, a stale read).
       ELSE LET v == jsnap[g]
                \* A follow-up needs a free slot; the switch waits for the sweep if none is free.
                f == IF queued THEN Alloc ELSE None
            IN
            /\ queued => FreeGens # {}
            \* g is served, so nothing runs live any more; the follow-up builds; the mark clears unless the bug keeps it.
            /\ vg' = [s |-> g, b |-> f, t |-> IF Mark = "Never" THEN v.t ELSE FALSE, o |-> v.o, l |-> FALSE]
            \* The follow-up's slot comes to life under the active definition.
            /\ status' = StatusBorn(f)
            /\ gdef' = GdefBorn(f, active)
            /\ cnt' = CntBorn(f)
            /\ split' = SplitBorn(f)
            /\ level' = LevelBorn(f)
            \* g's record is deleted; the follow-up's is written.
            /\ record' = RecordEnded(g, f)
            \* g's job is done; the follow-up's starts.
            /\ job' = JobWith(g, f)
            \* The transaction is over.
            /\ jsnap' = [jsnap EXCEPT ![g] = NoSnap]
            \* No follow-up waits any more.
            /\ queued' = FALSE
            \* Refreshes waiting for g return success; those waiting for the follow-up now wait for f.
            /\ cstate' = CallersTold(g, "ok")
            /\ Forgotten([c \in Callers |-> IF cgen[c] = FollowUp THEN f ELSE cgen[c]])
            \* An All-scope refresh returning output older than its call is recorded.
            /\ staleReturn' = (staleReturn \/
                 (Scope = "All" /\ \E c \in Callers : cstate[c] = "wait" /\ cgen[c] = g /\ level[g] < callAt[c]))
            \* Tree roots: the new served and building generations, if Materialized.
            /\ treeLive' = Trees(g, f)
            \* This build succeeded.
            /\ lastFailed' = FALSE
            \* Its record is deleted by its key; the follow-up's has the same key.
            /\ errored' = errored \ {gdef[g]}
  \* Nothing else changes.
  /\ UNCHANGED <<active, setting, pages, pos, jkind, dsnap, dsrc, src, drained, abandoned,
                 truncGen, actLeft, truncLeft, storeLeft, failLeft, refLeft>>

\* A running build fails (say its source collection was removed). It is one
\* validated transaction: the record turns ERRORED, the served generation stays,
\* and a queued follow-up starts.
BuildFail(g) ==
  \* Failures are bounded, and only the building generation's job fails.
  /\ failLeft > 0 /\ job[g] = "run" /\ vg.b = g
  /\ LET f == IF queued THEN Alloc ELSE None IN
     /\ queued => FreeGens # {}
     \* The served generation and the mark are untouched; the follow-up builds.
     /\ vg' = [vg EXCEPT !.b = f]
     /\ status' = StatusBorn(f)
     /\ gdef' = GdefBorn(f, active)
     /\ cnt' = CntBorn(f)
     /\ split' = SplitBorn(f)
     /\ level' = LevelBorn(f)
     \* g's record no longer says IN_PROGRESS; the follow-up's does.
     /\ record' = RecordEnded(g, f)
     \* g's job ends; the follow-up's starts.
     /\ job' = JobWith(g, f)
     \* Refreshes waiting for g return the error (in the bug, success); those waiting for the
     \* follow-up wait for f.
     /\ cstate' = CallersTold(g, IF RefreshResult = "FailedOk" THEN "ok" ELSE "failed")
     /\ Forgotten([c \in Callers |-> IF cgen[c] = FollowUp THEN f ELSE cgen[c]])
     /\ treeLive' = Trees(vg.s, f)
     \* Nothing waits for a follow-up any more.
     /\ queued' = FALSE
     \* The last build failed, unless a follow-up starts.
     /\ lastFailed' = (f = None)
     \* g's record says ERRORED; a follow-up builds the same definition, so its record takes that key.
     /\ errored' = IF f = None THEN errored \cup {gdef[g]} ELSE ErroredStarted(active)
  \* One failure used; g's open transaction, if any, is gone.
  /\ failLeft' = failLeft - 1
  /\ jsnap' = [jsnap EXCEPT ![g] = NoSnap]
  \* Nothing else changes.
  /\ UNCHANGED <<active, setting, pages, pos, jkind, dsnap, dsrc, src, drained, abandoned,
                 truncGen, staleReturn, actLeft, truncLeft, storeLeft, refLeft>>

\* ---------------------------------------------------------------------------
\* The user's requests. Each is one transaction that reads and writes h/vg/ with
\* a validated get, so regolith orders them with each other; they are atomic here.

\* The storage an activation of d goes by: d's own, since d is the active version from now on; or,
\* in the bug, that of the version it replaces.
ActivationStorage(d) == IF ActivateStorage = "New" THEN setting[d] ELSE storage

\* Definition d is activated. The latest activation wins. ended says that d was left just before,
\* which ended any build that runs, d's own included.
ActivateStep(d, ended) ==
  \* Activations are bounded.
  /\ actLeft > 0
  /\ actLeft' = actLeft - 1
  \* d becomes the active definition.
  /\ active' = d
  /\ IF ActivationStorage(d) = "OnDemand" THEN
            \* d stores nothing, so nothing is built: queries run live under d at once. What is
            \* stored is unused (the sweep takes it), any build is abandoned, and the mark clears.
            /\ vg' = [s |-> None, b |-> None, t |-> FALSE, o |-> FALSE, l |-> FALSE]
            /\ record' = RecordDropped(vg.b)
            /\ cstate' = CallersDropped(vg.b)
            /\ abandoned' = AbandonedWith(vg.b)
            /\ treeLive' = {}
            /\ queued' = FALSE
            /\ lastFailed' = FALSE
            /\ errored' = ErroredSettled
            /\ UNCHANGED <<status, gdef, cnt, split, level, job>>
     ELSE IF ended /\ vg.b # None /\ Reactivation = "KeepsBuild" THEN
            \* The bug: d's build has ended, its record is gone and its refreshes were told, but h/vg/
            \* still names it, so it is taken for a running one and nothing is built.
            /\ job' = JobWith(vg.b, None)
            /\ record' = RecordDropped(vg.b)
            /\ cstate' = CallersDropped(vg.b)
            /\ abandoned' = AbandonedWith(vg.b)
            /\ queued' = FALSE
            /\ UNCHANGED <<vg, status, gdef, cnt, split, level, treeLive, lastFailed, errored>>
     ELSE IF ~ended /\ vg.b # None /\ (gdef[vg.b] = d \/ Owes = "NoneRuns") THEN
            \* d is already being built: nothing changes. (In the bug, any running build is taken
            \* for d's, so d is never built.)
            UNCHANGED <<vg, status, gdef, cnt, split, level, record, job, cstate, treeLive, abandoned, queued, lastFailed, errored>>
     ELSE IF vg.s # None /\ gdef[vg.s] = d /\ (~vg.t \/ Owes = "NotServed") /\ Formed(vg.s, setting[d]) THEN
            \* d is the one served, and not truncated (the bug does not look at the mark), in the form d's
            \* storage asks for, which may have been patched while d was inactive: any other build is
            \* abandoned and nothing is built. d is stored, so
            \* a mark left from an OnDemand truncate no longer counts as one made while OnDemand.
            /\ vg' = [vg EXCEPT !.b = None, !.o = FALSE]
            /\ record' = RecordDropped(vg.b)
            /\ cstate' = CallersDropped(vg.b)
            /\ abandoned' = AbandonedWith(vg.b)
            /\ treeLive' = treeLive \cap {vg.s}
            /\ queued' = FALSE
            /\ lastFailed' = FALSE
            /\ errored' = ErroredSettled
            /\ UNCHANGED <<status, gdef, cnt, split, level, job>>
     ELSE
            \* Any other build is abandoned and d is built in a new generation. Until it is
            \* served, queries read the served generation, or, with none, run live under d.
            /\ FreeGens # {}
            /\ LET n == Alloc IN
               \* d is stored: any mark stops counting as one made while OnDemand. A view that ran
               \* live, under an OnDemand version or still waiting for its first build, goes on so.
               /\ vg' = [vg EXCEPT !.b = n, !.o = FALSE, !.l = LiveUntil # "ActivateDrops" /\ StaysLive]
               /\ status' = StatusBorn(n)
               /\ gdef' = GdefBorn(n, d)
               /\ cnt' = CntBorn(n)
               /\ split' = SplitBorn(n)
               /\ level' = LevelBorn(n)
               /\ record' = RecordStarted(vg.b, d)
               /\ job' = JobWith(None, n)
               /\ cstate' = CallersDropped(vg.b)
               /\ abandoned' = AbandonedWith(vg.b)
               \* The served generation keeps its form; the new one takes d's.
               /\ treeLive' = (treeLive \cap {vg.s})
                                  \cup (IF setting[d] = "Materialized" THEN {n} ELSE {})
               /\ queued' = FALSE
               /\ lastFailed' = FALSE
               /\ errored' = ErroredStarted(d)
  \* Callers that returned wait for nothing.
  /\ Forgotten(cgen)
  \* Nothing else changes.
  /\ UNCHANGED <<setting, pages, pos, jsnap, jkind, dsnap, dsrc, src, drained,
                 truncGen, staleReturn, truncLeft, storeLeft, failLeft, refLeft>>

\* A user activates definition d.
Activate(d) == ActivateStep(d, FALSE)

\* A user leaves the active definition and comes back to it: its version is deactivated and activated
\* again, or one transaction activates another definition and then this one. Nothing is built in
\* between, so leaving and coming back are one step here; it counts as an activation.
Reactivate == Reactivation # "Off" /\ ActivateStep(active, TRUE)

\* Caller c refreshes the view.
Refresh(c) ==
  \* A caller that is not waiting already, with a refresh left.
  /\ cstate[c] # "wait" /\ CanRefresh
  /\ UseRefresh
  \* While it waits, it remembers how far the sources were when it called.
  /\ callAt' = [callAt EXCEPT ![c] = IF storage = "OnDemand" THEN 0 ELSE src]
  /\ IF storage = "OnDemand" THEN
            \* Nothing stored: the refresh clears the mark and returns at once.
            /\ vg' = [vg EXCEPT !.t = FALSE]
            /\ cstate' = [cstate EXCEPT ![c] = "ok"]
            /\ UNCHANGED <<status, gdef, cnt, split, level, record, job, cgen, queued, treeLive,
                           abandoned, lastFailed, errored>>
     ELSE IF vg.b = None THEN
            \* No build runs: a new build of the active definition starts, and c waits for it.
            /\ FreeGens # {}
            /\ LET n == Alloc IN
               /\ vg' = [vg EXCEPT !.b = n, !.t = IF Mark = "Start" THEN FALSE ELSE vg.t]
               /\ status' = StatusBorn(n)
               /\ gdef' = GdefBorn(n, active)
               /\ cnt' = CntBorn(n)
               /\ split' = SplitBorn(n)
               /\ level' = LevelBorn(n)
               /\ record' = RecordStarted(None, active)
               /\ job' = JobWith(None, n)
               /\ cstate' = [cstate EXCEPT ![c] = "wait"]
               /\ cgen' = [cgen EXCEPT ![c] = n]
               /\ treeLive' = Trees(vg.s, n)
               /\ lastFailed' = FALSE
               /\ errored' = ErroredStarted(active)
               /\ UNCHANGED <<queued, abandoned>>
     ELSE IF Scope = "All" /\ AllRefresh = "Queue" THEN
            \* An All-scope view during a build: c waits for the one queued follow-up.
            /\ queued' = TRUE
            /\ cstate' = [cstate EXCEPT ![c] = "wait"]
            /\ cgen' = [cgen EXCEPT ![c] = FollowUp]
            /\ UNCHANGED <<vg, status, gdef, cnt, split, level, record, job, treeLive, abandoned, lastFailed, errored>>
     ELSE IF OnRefresh = "SecondBuild" THEN
            \* The bug: a second build starts beside the running one, and h/vg/ names only one. Both are of
            \* the active definition, so the second writes its action record over the first one's.
            /\ FreeGens # {}
            /\ LET n == Alloc IN
               /\ status' = StatusBorn(n)
               /\ gdef' = GdefBorn(n, active)
               /\ cnt' = CntBorn(n)
               /\ split' = SplitBorn(n)
               /\ level' = LevelBorn(n)
               /\ record' = RecordStarted(None, active)
               /\ job' = JobWith(None, n)
               /\ cstate' = [cstate EXCEPT ![c] = "wait"]
               /\ cgen' = [cgen EXCEPT ![c] = n]
               /\ UNCHANGED <<vg, queued, treeLive, abandoned, lastFailed, errored>>
     ELSE IF OnRefresh = "Restart" THEN
            \* The bug: the running build is abandoned and a new one starts; its waiters move to it.
            /\ FreeGens # {}
            /\ LET n == Alloc IN
               /\ vg' = [vg EXCEPT !.b = n]
               /\ status' = StatusBorn(n)
               /\ gdef' = GdefBorn(n, active)
               /\ cnt' = CntBorn(n)
               /\ split' = SplitBorn(n)
               /\ level' = LevelBorn(n)
               /\ record' = RecordStarted(vg.b, active)
               /\ job' = JobWith(None, n)
               /\ cstate' = [cstate EXCEPT ![c] = "wait"]
               /\ cgen' = [k \in Callers |-> IF k = c \/ (cstate[k] = "wait" /\ cgen[k] = vg.b) THEN n ELSE cgen[k]]
               /\ abandoned' = AbandonedWith(vg.b)
               /\ treeLive' = Trees(vg.s, n)
               /\ UNCHANGED <<queued, lastFailed, errored>>
     ELSE
            \* A build of the active definition runs: c joins it and waits for it.
            /\ cstate' = [cstate EXCEPT ![c] = "wait"]
            /\ cgen' = [cgen EXCEPT ![c] = vg.b]
            /\ UNCHANGED <<vg, status, gdef, cnt, split, level, record, job, queued, treeLive, abandoned, lastFailed, errored>>
  \* Nothing else changes.
  /\ UNCHANGED <<active, setting, pages, pos, jsnap, jkind, dsnap, dsrc, src, drained, truncGen,
                 staleReturn, actLeft, truncLeft, storeLeft, failLeft>>

\* A waiting caller's deadline passes: it stops waiting, and the build goes on.
GiveUp(c) ==
  \* Only a waiting caller gives up.
  /\ cstate[c] = "wait"
  \* It gets its deadline's error (in the bug, success) and may call refresh again.
  /\ cstate' = [cstate EXCEPT ![c] = IF RefreshResult = "TimeoutOk" THEN "ok" ELSE "timeout"]
  /\ Forgotten(cgen)
  \* Nothing else changes: the build it waited for keeps running.
  /\ UNCHANGED <<vg, active, setting, status, gdef, pages, pos, cnt, split, level, record, job, jsnap, jkind,
                 dsnap, dsrc, src, drained, queued, treeLive, abandoned, truncGen,
                 lastFailed, errored, staleReturn, actLeft, truncLeft, storeLeft, failLeft, refLeft>>

\* A user truncates the view: one transaction switches it to a new, empty,
\* served generation with the truncated mark, and abandons any build.
TruncateView ==
  \* Truncates are bounded.
  /\ truncLeft > 0
  /\ truncLeft' = truncLeft - 1
  /\ IF storage = "OnDemand"
       \* Nothing stored: only the mark is set, so queries return nothing; it was set while OnDemand.
       THEN /\ vg' = [vg EXCEPT !.t = TRUE, !.o = TRUE]
            /\ UNCHANGED <<status, gdef, pages, cnt, split, level, record, job, cstate, treeLive, abandoned,
                           truncGen, queued, lastFailed, errored>>
       ELSE /\ FreeGens # {}
            /\ LET n == Alloc IN
               \* The new generation is served, nothing builds, and the view is marked.
               /\ vg' = [s |-> n, b |-> None, t |-> TRUE, o |-> FALSE, l |-> FALSE]
               /\ status' = StatusBorn(n)
               /\ gdef' = GdefBorn(n, active)
               \* It is complete as it is: empty.
               /\ pages' = [pages EXCEPT ![n] = P]
               /\ cnt' = CntBorn(n)
               /\ split' = SplitBorn(n)
               /\ level' = LevelBorn(n)
               \* Any build is abandoned with its record and its waiters.
               /\ record' = RecordDropped(vg.b)
               /\ job' = job
               /\ cstate' = CallersDropped(vg.b)
               /\ abandoned' = AbandonedWith(vg.b)
               /\ truncGen' = truncGen \cup {n}
               /\ treeLive' = Trees(None, n)
               /\ queued' = FALSE
               /\ lastFailed' = FALSE
               /\ errored' = ErroredSettled
  \* Callers that returned wait for nothing.
  /\ Forgotten(cgen)
  \* Nothing else changes.
  /\ UNCHANGED <<active, setting, pos, jsnap, jkind, dsnap, dsrc, src, drained,
                 staleReturn, actLeft, storeLeft, failLeft, refLeft>>

\* A user changes the storage of the view version with definition d to st through patch_collection.
SetStorage(d, st) ==
  \* Changes are bounded, and st differs from d's current setting.
  /\ storeLeft > 0 /\ st # setting[d]
  /\ storeLeft' = storeLeft - 1
  /\ setting' = [setting EXCEPT ![d] = st]
  /\ CASE d # active /\ InactivePatch = "SaveOnly" ->
            \* An inactive version: only its value is saved, for when it is activated.
            UNCHANGED <<vg, status, gdef, cnt, split, level, record, job, cstate, treeLive, abandoned, lastFailed, errored>>
       [] (d = active \/ InactivePatch = "Applies") /\ setting[d] = "OnDemand" ->
            \* From OnDemand to a stored form: a full build starts.
            /\ FreeGens # {}
            /\ LET n == Alloc IN
               \* The view is stored now: a mark from an OnDemand truncate stops counting as one made
               \* while OnDemand, so a patch back to OnDemand must clear it. Unless it is marked, it ran
               \* live until now and goes on so until the build completes.
               /\ vg' = [vg EXCEPT !.b = n, !.o = FALSE, !.l = LiveUntil # "PatchDrops" /\ StaysLive]
               /\ status' = StatusBorn(n)
               /\ gdef' = GdefBorn(n, active)
               /\ cnt' = CntBorn(n)
               /\ split' = SplitBorn(n)
               /\ level' = LevelBorn(n)
               /\ record' = RecordStarted(None, active)
               /\ job' = JobWith(None, n)
               /\ treeLive' = IF st = "Materialized" THEN {n} ELSE {}
               /\ lastFailed' = FALSE
               /\ errored' = ErroredStarted(active)
               /\ UNCHANGED <<cstate, abandoned>>
       [] (d = active \/ InactivePatch = "Applies") /\ st = "OnDemand" ->
            \* To OnDemand: every generation is unused (the sweep takes them), any build is abandoned,
            \* and the mark clears, so the view runs live at once (the bug keeps it).
            /\ vg' = [vg EXCEPT !.s = None, !.b = None, !.l = FALSE, !.t = IF PatchMark = "Clear" THEN FALSE ELSE vg.t]
            /\ record' = RecordDropped(vg.b)
            /\ cstate' = CallersDropped(vg.b)
            /\ abandoned' = AbandonedWith(vg.b)
            /\ treeLive' = {}
            /\ lastFailed' = FALSE
            /\ errored' = ErroredSettled
            /\ UNCHANGED <<status, gdef, cnt, split, level, job>>
       [] OTHER ->
            \* Between Dagless and Materialized, with something stored either way.
            IF Owes = "AnyForm" THEN
               \* The bug: nobody notices that the output has another form now.
               UNCHANGED <<vg, status, gdef, cnt, split, level, record, job, cstate, treeLive, abandoned, lastFailed, errored>>
            ELSE IF vg.s # None /\ gdef[vg.s] = active /\ ~vg.t /\ Formed(vg.s, st) THEN
               \* Patched back before the rebuild was served: what is served has the form already, so the
               \* rebuild is abandoned and nothing is built.
               /\ vg' = [vg EXCEPT !.b = None]
               /\ record' = RecordDropped(vg.b)
               /\ cstate' = CallersDropped(vg.b)
               /\ abandoned' = AbandonedWith(vg.b)
               /\ treeLive' = treeLive \cap {vg.s}
               /\ lastFailed' = FALSE
               /\ errored' = ErroredSettled
               /\ UNCHANGED <<status, gdef, cnt, split, level, job>>
            ELSE
               \* Otherwise a running build, which has the old form, is abandoned and a build in the new
               \* form starts. What is served stays served, in its old form, until that build completes.
               /\ FreeGens # {}
               /\ LET n == Alloc IN
                  /\ vg' = [vg EXCEPT !.b = n]
                  /\ status' = StatusBorn(n)
                  /\ gdef' = GdefBorn(n, active)
                  /\ cnt' = CntBorn(n)
                  /\ split' = SplitBorn(n)
                  /\ level' = LevelBorn(n)
                  /\ record' = RecordStarted(vg.b, active)
                  /\ job' = JobWith(None, n)
                  /\ cstate' = CallersDropped(vg.b)
                  /\ abandoned' = AbandonedWith(vg.b)
                  /\ treeLive' = (treeLive \cap {vg.s}) \cup (IF st = "Materialized" THEN {n} ELSE {})
                  /\ lastFailed' = FALSE
                  /\ errored' = ErroredStarted(active)
  \* A queued follow-up is dropped when the build it follows is abandoned.
  /\ queued' = IF Owes # "AnyForm" /\ (d = active \/ InactivePatch = "Applies") THEN FALSE ELSE queued
  \* Callers that returned wait for nothing.
  /\ Forgotten(cgen)
  \* Nothing else changes.
  /\ UNCHANGED <<active, pages, pos, jsnap, jkind, dsnap, dsrc, src, drained,
                 truncGen, staleReturn, actLeft, truncLeft, failLeft, refLeft>>

\* ---------------------------------------------------------------------------
\* The sweep, and the model's slot reuse.

\* The generations the sweep may take: neither served nor building (in the bug, only not served).
Sweepable(g) == IF SweepGuard = "ServingAndBuilding" THEN g \notin Named(vg) ELSE g # vg.s

\* The sweep range-deletes generation g's local keys, and its counters with them.
\* The code removes them a bounded page per transaction, each page reading
\* h/vg/ validated. That is this one step: a generation h/vg/ stops naming is
\* never named again and nobody writes into it, so the pages before the last
\* change nothing anyone can see.
Sweep(g) ==
  \* A live generation nobody serves or builds.
  /\ status[g] = "live" /\ Sweepable(g)
  /\ status' = [status EXCEPT ![g] = "swept"]
  \* Its position keys go.
  /\ pos' = [pos EXCEPT ![g] = 0]
  \* Its entry count goes too, unless the bug leaves it.
  /\ cnt' = IF SweepCounters = "Off" THEN cnt ELSE [cnt EXCEPT ![g] = -1]
  \* And so does its split count, a key of its own, unless either bug leaves it.
  /\ split' = IF SweepCounters = "On" THEN [split EXCEPT ![g] = -1] ELSE split
  \* Its tree root, if any, is no longer live.
  /\ treeLive' = treeLive \ {g}
  \* Nothing else changes.
  /\ UNCHANGED <<vg, active, setting, gdef, pages, level, record, job, jsnap, jkind, dsnap, dsrc,
                 src, drained, queued, cstate, cgen, callAt, abandoned, truncGen, lastFailed, errored,
                 staleReturn, actLeft, truncLeft, storeLeft, failLeft, refLeft>>

\* Whether anything still names slot g.
Referenced(g) ==
  \/ job[g] = "run"
  \/ \E c \in Callers : cstate[c] = "wait" /\ cgen[c] = g
  \/ g \in {dsnap.s, dsnap.b}
  \/ \E h \in Gens : g \in {jsnap[h].s, jsnap[h].b}
  \/ g \in Named(vg)

\* A swept slot nothing names is handed back to the pool (a fresh ID in the code).
Free(g) ==
  /\ status[g] = "swept" /\ ~Referenced(g)
  /\ status' = [status EXCEPT ![g] = "free"]
  \* Its tables reset, as a fresh ID would have them.
  /\ gdef' = [gdef EXCEPT ![g] = "none"]
  /\ pages' = [pages EXCEPT ![g] = 0]
  /\ pos' = [pos EXCEPT ![g] = 0]
  /\ cnt' = [cnt EXCEPT ![g] = -1]
  /\ split' = [split EXCEPT ![g] = -1]
  /\ level' = [level EXCEPT ![g] = 0]
  /\ abandoned' = abandoned \ {g}
  /\ truncGen' = truncGen \ {g}
  \* Nothing else changes.
  /\ UNCHANGED <<vg, active, setting, record, job, jsnap, jkind, dsnap, dsrc, src, drained, queued, cstate,
                 cgen, callAt, treeLive, lastFailed, errored, staleReturn, actLeft, truncLeft, storeLeft,
                 failLeft, refLeft>>

\* ---------------------------------------------------------------------------

\* One job step for slot g: open a transaction, or commit it.
JobStep(g) == JobRead(g) \/ PageCommit(g) \/ SwitchCommit(g)
\* One drain step.
DrainStep == DrainRead \/ DrainCommit

\* Everything that can happen next.
Next ==
  \/ SourceWrite
  \/ DrainStep
  \/ \E g \in Gens : JobStep(g) \/ BuildFail(g) \/ Sweep(g) \/ Free(g)
  \/ \E d \in Defs : Activate(d)
  \/ Reactivate
  \/ \E c \in Callers : Refresh(c) \/ GiveUp(c)
  \/ TruncateView
  \/ \E d \in Defs, st \in Storages : SetStorage(d, st)

\* The background tasks keep running: jobs, the drain, the sweep and slot reuse.
Fairness ==
  /\ WF_vars(DrainStep)
  /\ \A g \in Gens : WF_vars(JobStep(g)) /\ WF_vars(Sweep(g)) /\ WF_vars(Free(g))

\* The whole behaviour.
Spec == Init /\ [][Next]_vars /\ Fairness

\* ---------------------------------------------------------------------------
\* What must always hold.

\* Queries never see a half-built generation: the served one is complete, or the truncate's empty one.
INV_ServingComplete == vg.s # None => (pages[vg.s] = P \/ vg.s \in truncGen)

\* An abandoned build never becomes the served generation.
INV_AbandonedNeverServes == vg.s \notin abandoned

\* The sweep never removes the served or the building generation.
INV_SweepSafe == \A g \in Named(vg) : status[g] = "live"

\* Nobody writes into a generation after the sweep removed it.
INV_DeadGenEmpty == \A g \in Gens : status[g] # "live" => pos[g] = 0

\* Both counters live and die with their generation, each under its own key, and the entry count
\* equals the position keys.
INV_CountsScoped == \A g \in Gens : IF status[g] = "live" THEN cnt[g] = pos[g] /\ split[g] = 0
                                                         ELSE cnt[g] = -1 /\ split[g] = -1

\* The builds that run: a job is at work on the generation and nobody abandoned it. An abandoned
\* build's job may go on for one more read, finds its generation gone from h/vg/, and ends.
Running == {g \in Gens : job[g] = "run" /\ g \notin abandoned}

\* At most one build runs, and a follow-up is queued only behind one. It counts the builds, not their
\* records: two builds of one definition would share a record.
INV_OneBuild == /\ Cardinality(Running) <= 1
                /\ queued => vg.b # None

\* The one record that says IN_PROGRESS is for the definition h/vg/ names as being built, and with
\* nothing building there is none.
INV_RecordIffBuilding == record = IF vg.b = None THEN {} ELSE {gdef[vg.b]}

\* ListActions shows a failed build exactly when the view's last build failed and nothing has started
\* or settled the view since, and it names the definition that failed, the one still active.
INV_FailureListed == errored = IF lastFailed THEN {active} ELSE {}

\* The build h/vg/ names runs: a job is at work on it, so the view never waits for one that ended.
INV_BuildingRuns == vg.b # None => vg.b \in Running

\* A build in progress is always of the active definition.
INV_BuildingIsActive == vg.b # None => gdef[vg.b] = active

\* A truncate's generation, while served, is empty.
INV_TruncatedServesEmpty == vg.s \in truncGen => pos[vg.s] = 0

\* The truncated mark means the view serves the truncate's empty generation (or nothing, under OnDemand).
INV_MarkMeansEmpty == (vg.t /\ vg.s # None) => (vg.s \in truncGen /\ pos[vg.s] = 0)

\* A change the drain took is in the served generation (an incremental view, not truncated).
INV_NoLostChange == (Noted /\ vg.s # None /\ vg.s \notin truncGen) => level[vg.s] >= drained

\* An All-scope refresh never returns output older than the sources at its call.
INV_RefreshFresh == ~staleReturn

\* Only a served or building generation has a live tree root, and a build has one exactly when the
\* active version is Materialized: it is filled in the form the storage asks for.
INV_TreesLive == /\ treeLive \subseteq Named(vg)
                 /\ vg.b # None => (vg.b \in treeLive <=> storage = "Materialized")

\* Once nothing builds and the last build did not fail, a stored view serves its output in the form
\* its storage asks for: no view is left Materialized over rows, which cannot sync, or Dagless over
\* blocks, which it was told not to keep.
INV_FormFollowsStorage ==
  (storage # "OnDemand" /\ vg.b = None /\ ~lastFailed) => (vg.s \in treeLive <=> storage = "Materialized")

\* Once nothing builds and the last build did not fail, a stored view serves a generation, and it
\* is the active definition's: no stored view is left with nothing served and nothing on its way.
INV_ServesActive == (storage # "OnDemand" /\ vg.b = None /\ ~lastFailed) => (vg.s # None /\ gdef[vg.s] = active)

\* While the active version is OnDemand nothing is served from store and nothing builds, so every
\* query runs live under the active definition, whichever version was active before.
INV_OnDemandLive == storage = "OnDemand" => Named(vg) = {}

\* An OnDemand view is marked truncated only by a truncate made while it was
\* OnDemand: a patch of a truncated stored view to OnDemand runs it live at once.
INV_OnDemandMarkOwn == (storage = "OnDemand" /\ vg.t) => vg.o

\* A view whose storage nobody has changed was never OnDemand, so no query of it runs live: until its
\* first build completes it returns nothing.
INV_NewViewNotLive == storeLeft = StoreChanges => Answer # "live"

\* Every safety property at once.
Safety == /\ INV_BuildingRuns /\ INV_ServingComplete /\ INV_AbandonedNeverServes /\ INV_SweepSafe /\ INV_DeadGenEmpty
          /\ INV_CountsScoped /\ INV_OneBuild /\ INV_RecordIffBuilding /\ INV_BuildingIsActive
          /\ INV_TruncatedServesEmpty /\ INV_MarkMeansEmpty /\ INV_NoLostChange /\ INV_RefreshFresh
          /\ INV_TreesLive /\ INV_FormFollowsStorage /\ INV_ServesActive /\ INV_OnDemandLive /\ INV_FailureListed
          /\ INV_OnDemandMarkOwn /\ INV_NewViewNotLive

\* A view that runs live never turns empty by itself: only a truncate makes it return nothing, and
\* only a completed build makes it return stored output.
PROP_LiveUntilBuilt == [][(Answer = "live" /\ ~vg'.t) => Answer' # "nothing"]_vars

\* A view that returns nothing starts running live only as an OnDemand view: a view whose first
\* build still runs or has failed returns nothing, and never shows its query's live output.
PROP_NothingUntilBuilt == [][(Answer = "nothing" /\ Answer' = "live") => storage' = "OnDemand"]_vars

\* ---------------------------------------------------------------------------
\* What must eventually hold, and what a single step must do.

\* Activating a stored version of a truncated view leaves a build running: that is how an
\* activation ends the truncation.
PROP_ActivationEndsTruncation ==
  [][(actLeft' < actLeft /\ vg.t /\ storage' # "OnDemand") => vg'.b # None]_vars

\* After the user's last request, every build ends and the node serves the
\* last activated definition (unless the view is OnDemand, truncated, or its
\* last build failed, each of which the user sees).
PROP_ServesLastActivated ==
  <>[](/\ vg.b = None
       /\ (storage = "OnDemand" \/ lastFailed \/ vg.t \/ (vg.s # None /\ gdef[vg.s] = active)))

\* Every refresh returns, however often refreshes come. (A caller that gives up
\* returns too, but giving up is the caller's choice, not fair, so a behaviour
\* where a patient caller waits forever is a counterexample.)
PROP_RefreshReturns == \A c \in Callers : (cstate[c] = "wait") ~> (cstate[c] # "wait")

\* What this step did to the build caller c waits for, read from h/vg/ and the failure budget and not
\* from what c is told:
FateOf(c) ==
  \* nothing happened to any build, so c stopped waiting by itself;
  IF vg' = vg THEN "timeout"
  \* c's build is the served generation now;
  ELSE IF vg'.s = cgen[c] THEN "ok"
  \* a build failed, and it was c's (one waiting for the follow-up names no slot yet);
  ELSE IF failLeft' < failLeft /\ vg.b = cgen[c] THEN "failed"
  \* otherwise c's build, or the follow-up it waited for, will never be served.
  ELSE "abandoned"

\* Every refresh that returns is told what became of its own build: never success for one that failed
\* or was abandoned, and never the result of the build before its follow-up.
PROP_RefreshTold ==
  [][\A c \in Callers : (cstate[c] = "wait" /\ cstate'[c] # "wait") => cstate'[c] = FateOf(c)]_vars
====
