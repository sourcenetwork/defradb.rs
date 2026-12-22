---- MODULE ViewDocIdIndex ----
\* The story: some views are built from a whole collection at once (All
\* scope). Such a build must read every document in docID order. Sorting them
\* would hold the whole collection in memory and could take the machine down,
\* so the node adds an index on `_docID` to the collection, and the build reads
\* through it one page at a time.
\*
\* Who acts:
\*   - clients, who each add one All-scope view over the same collection, and
\*     later refresh it;
\*   - the node, which fills a new index with the documents already stored, a
\*     few at a time, in the background (the fill);
\*   - the builds, one per view at a time, which wait for the fill and then
\*     read their input through the index;
\*   - writers, who create and delete documents meanwhile;
\*   - the user, who owns the index and may drop it at any moment.
\*
\* The rules the node follows:
\*   1. The view and the index are written in one transaction, by what that
\*      transaction read. If another request added the index first, the
\*      transaction conflicts and runs again, finds that index, and uses it.
\*   2. If the fill fails, every build waiting for it fails with its error. The
\*      next build of a view replaces the failed index with a new, empty one
\*      and waits again.
\*   3. The index can always be added, a chunk collection's included: the node
\*      adds it itself, so the rule that keeps users off a chunk collection's
\*      indexes does not stop it.
\*   4. A build that finds no index, at its start or part way, adds it and
\*      waits. Part way, it then goes on after the last docID it read.
\*
\* What must never happen: a build holding more than a page of documents; a
\* request that fails and leaves its view behind; a valid view refused; a
\* second index added beside one another request added; a build
\* that completes without a document it should have, or with one deleted before
\* it began; a build that waits forever.
\*
\* Left out: what the view serves while a build runs or after it fails
\* (ViewGeneration has that: it keeps what it had). An activation of an
\* All-scope version adds the index the way AddView does here, in its own
\* transaction. A deleted document's place in its group comes from the deletion
\* markers, not from this index.
\*
\* Code it models (the index steps are new with #3647):
\*   crates/database/db/src/view/client/mod.rs DbTransactionRegistry::add_view
\*   crates/database/db/src/view/ops.rs DB::refresh_views; crates/database/db/src/view/paged.rs DB::view_output
\*   crates/database/db/src/index/create.rs DB::stage_index_definition
\*   crates/database/db/src/index/backfill.rs DB::backfill_index,
\*     record_backfill_failure
\*   crates/database/db/src/collection/index_status.rs: writers stop
\*     maintaining an index whose fill failed
\*   crates/database/db/src/chunk/user_writes.rs ensure_admin_changeable

\* Numbers, and the size of a set.
EXTENDS Naturals, FiniteSets

CONSTANTS
  Views,       \* the views clients add, each All scope over the one collection
  MaxDoc,      \* documents are 1..MaxDoc; the number stands for the docID's place in docID order
  Stored,      \* the documents already stored when the story starts
  MaxWrites,   \* how many creates and deletes may happen
  MaxRefresh,  \* how many refreshes may start
  MaxFails,    \* how many fills may fail
  MaxDrops,    \* how many times the user drops the index
  MaxErrors,   \* how many times adding the index may genuinely fail
  AddMode,     \* "OneTxn": view and index together; "TwoTxns": the view first, a bug
  NodeAdds,    \* TRUE: the node may add the index to any source; FALSE: the source refuses it, a bug
  OnMissing,   \* "Add": a build with no index adds it; "Sort": it sorts in memory, a bug
  OnFailed,    \* "Fail": a failed fill fails the build; "Sort" or "Wait" are bugs
  OnRetry,     \* "Replace": the next build adds a fresh index; "Resume" or "Never" are bugs
  WaitForFill, \* TRUE: a build reads only a filled index; FALSE: it reads one still filling, a bug
  PageCheck,   \* TRUE: each page checks the index is there and ready; FALSE is a bug
  AddCheck     \* TRUE: the add's commit conflicts if the index changed since its read; FALSE is a bug

\* Each switch holds one of its named values.
ASSUME AddMode \in {"OneTxn", "TwoTxns"}
ASSUME NodeAdds \in BOOLEAN
ASSUME OnMissing \in {"Add", "Sort"}
ASSUME OnFailed \in {"Fail", "Sort", "Wait"}
ASSUME OnRetry \in {"Replace", "Resume", "Never"}
ASSUME WaitForFill \in BOOLEAN
ASSUME PageCheck \in BOOLEAN

\* Every document that can ever exist.
Docs == 1..MaxDoc

\* The stored documents are some of them.
ASSUME Stored \subseteq Docs

VARIABLES
  docs,     \* the documents stored now
  fresh,    \* the documents not created yet
  index,    \* "none", "filling", "ready" or "failed"
  indexId,  \* counts the indexes ever added, so a reader can tell one from the next
  entries,  \* the documents the index lists
  add,      \* add[v]: "idle", "read", "viewOnly", "ok", "refused" or "error"
  seen,     \* seen[v]: the index state and count v's request read
  created,  \* the views that exist
  dup,      \* whether a request ever added an index while one was already there
  build,    \* build[v]: "none", "start", "wait", "page", "done" or "failed"
  last,     \* last[v]: the last docID v's build read, 0 before the first
  out,      \* out[v]: the documents v's build has read
  held,     \* held[v]: how many documents v's build holds in memory at once
  always,   \* always[v]: the documents stored the whole time since v's build began
  ever,     \* ever[v]: the documents stored at any time since v's build began
  failedAt, \* failedAt[v]: how many fills had failed when v's build began
  writes,   \* how many writes happened
  refreshes,\* how many refreshes started
  fails,    \* how many fills failed
  drops,    \* how many times the index was dropped
  errors    \* how many index adds genuinely failed

\* Everything that can change.
vars == <<docs, fresh, index, indexId, entries, add, seen, created, dup, build, last,
          out, held, always, ever, failedAt, writes, refreshes, fails, drops, errors>>

\* What a build tracks, grouped so other actions can say "no build changed".
buildVars == <<build, last, out, held, always, ever, failedAt>>

\* The index, grouped the same way.
indexVars == <<index, indexId, entries>>

\* The requests, grouped the same way.
addVars == <<add, seen, created, dup>>

\* The counters that bound the story, grouped the same way.
counts == <<writes, refreshes, fails, drops, errors>>

\* At first some documents are stored, there is no index and no view.
Init ==
  /\ docs = Stored                                     \* what the collection holds
  /\ fresh = Docs \ Stored                             \* the rest may be created later
  /\ index = "none"                                    \* no index yet
  /\ indexId = 0                                       \* none was ever added
  /\ entries = {}                                      \* so it lists nothing
  /\ add = [v \in Views |-> "idle"]                    \* no request has started
  /\ seen = [v \in Views |-> <<"none", 0>>]            \* nothing was read
  /\ created = {}                                      \* no view exists
  /\ dup = FALSE                                       \* and no index was added twice
  /\ build = [v \in Views |-> "none"]                  \* nothing builds
  /\ last = [v \in Views |-> 0]                        \* nothing was read
  /\ out = [v \in Views |-> {}]                        \* no output
  /\ held = [v \in Views |-> 0]                        \* nothing in memory
  /\ always = [v \in Views |-> {}]                     \* set when a build begins
  /\ ever = [v \in Views |-> {}]                       \* set when a build begins
  /\ failedAt = [v \in Views |-> 0]                    \* set when a build begins
  /\ writes = 0 /\ refreshes = 0 /\ fails = 0 /\ drops = 0 /\ errors = 0 \* all counts at zero

\* Adding an index: a new one, with a count of its own, that lists nothing yet.
NewIndex ==
  /\ index' = "filling"                                \* its fill starts
  /\ indexId' = indexId + 1                            \* it is not the one before it
  /\ entries' = {}                                     \* it starts empty

\* View v's build begins: it has read nothing and follows the documents from here.
BeginBuild(v) ==
  /\ build' = [build EXCEPT ![v] = "start"]            \* it looks at the index first
  /\ last' = [last EXCEPT ![v] = 0]                    \* from the first docID
  /\ out' = [out EXCEPT ![v] = {}]                     \* with no output yet
  /\ held' = [held EXCEPT ![v] = 0]                    \* and nothing in memory
  /\ always' = [always EXCEPT ![v] = docs]             \* what is stored at this moment
  /\ ever' = [ever EXCEPT ![v] = docs]                 \* the same, to start with
  /\ failedAt' = [failedAt EXCEPT ![v] = fails]        \* the failures before this build

\* ---- Adding a view ----

\* A request opens its transaction and reads whether there is an index.
AddRead(v) ==
  /\ add[v] = "idle"                                   \* not started, or running again
  /\ add' = [add EXCEPT ![v] = "read"]                 \* it has read
  /\ seen' = [seen EXCEPT ![v] = <<index, indexId>>]   \* what it read
  /\ UNCHANGED <<docs, fresh, created, dup, indexVars, buildVars, counts>>

\* The correct request: the view and the index commit together or not at all.
AddCommit(v) ==
  /\ AddMode = "OneTxn"                                \* the rule
  /\ add[v] = "read"                                   \* it read the index
  /\ IF AddCheck /\ ((seen[v][1] = "none") # (index = "none") \/ seen[v][2] # indexId)
     THEN /\ add' = [add EXCEPT ![v] = "idle"]         \* the index changed: conflict, run again
          /\ UNCHANGED <<created, dup, indexVars, buildVars>> \* and nothing was written
     ELSE IF seen[v][1] = "none" /\ ~NodeAdds
     THEN /\ add' = [add EXCEPT ![v] = "refused"]      \* RED: the source refuses the node's index
          /\ UNCHANGED <<created, dup, indexVars, buildVars>> \* so there is no view
     ELSE /\ add' = [add EXCEPT ![v] = "ok"]           \* the commit lands, acting on what it read
          /\ created' = created \cup {v}               \* the view exists
          /\ IF seen[v][1] = "none"                    \* it read no index, so it writes one
             THEN /\ NewIndex                          \* a new index
                  /\ dup' = (dup \/ index # "none")    \* a second one, if another was there by now
             ELSE UNCHANGED <<indexVars, dup>>         \* it read one, so it uses it
          /\ BeginBuild(v)                             \* and its first build begins
  /\ UNCHANGED <<docs, fresh, seen, counts>>

\* Adding the index can genuinely fail, such as on a storage error. With one
\* transaction that takes the view with it.
AddError(v) ==
  /\ errors < MaxErrors                                \* it may still happen
  /\ add[v] \in {"read", "viewOnly"}                   \* while the index is being added
  /\ seen[v][1] = "none"                               \* it had an index to add
  /\ errors' = errors + 1                              \* count it
  /\ add' = [add EXCEPT ![v] = "error"]                \* the client gets the error
  /\ UNCHANGED <<docs, fresh, seen, created, dup, indexVars, buildVars, writes, refreshes, fails, drops>>

\* RED, first half: the view commits on its own.
AddViewAlone(v) ==
  /\ AddMode = "TwoTxns"                               \* only in the broken design
  /\ add[v] = "read"                                   \* it read the index
  /\ add' = [add EXCEPT ![v] = "viewOnly"]             \* half done
  /\ created' = created \cup {v}                       \* the view is there already
  /\ UNCHANGED <<docs, fresh, seen, dup, indexVars, buildVars, counts>>

\* RED, second half: the index is added next, by what the request read earlier.
AddIndexAlone(v) ==
  /\ add[v] = "viewOnly"                               \* after the first half
  /\ IF seen[v][1] = "none" /\ index # "none"
     THEN /\ add' = [add EXCEPT ![v] = "refused"]      \* "index already exists": the client gets an error
          /\ UNCHANGED <<indexVars, buildVars>>        \* but the view stays
     ELSE /\ add' = [add EXCEPT ![v] = "ok"]           \* nobody was in the way
          /\ IF index = "none" THEN NewIndex ELSE UNCHANGED indexVars \* the index, if needed
          /\ BeginBuild(v)                             \* and the first build
  /\ UNCHANGED <<docs, fresh, seen, created, dup, counts>>

\* ---- The index: its fill, its failure, its drop ----

\* The fill adds the next stored document the index lacks, or finds none left
\* and marks the index ready.
Fill ==
  /\ index = "filling"                                 \* while it is being filled
  /\ IF docs \subseteq entries
     THEN /\ index' = "ready"                          \* all there: builds may read it
          /\ UNCHANGED entries                         \* nothing to add
     ELSE /\ \E d \in docs \ entries :                 \* otherwise the lowest one missing
               /\ \A e \in docs \ entries : d <= e     \* (the lowest)
               /\ entries' = entries \cup {d}          \* is added
          /\ UNCHANGED index                           \* and the fill goes on
  /\ UNCHANGED <<docs, fresh, indexId, addVars, buildVars, counts>>

\* The fill fails. The index stays listed as failed, and writers stop keeping
\* it up to date.
FillFails ==
  /\ index = "filling" /\ fails < MaxFails             \* a fill is running and may fail
  /\ index' = "failed"                                 \* it is listed as failed
  /\ fails' = fails + 1                                \* count it
  /\ UNCHANGED <<docs, fresh, indexId, entries, addVars, buildVars, writes, refreshes, drops, errors>>

\* The user drops the index, whatever state it is in. That is never refused.
Drop ==
  /\ index # "none" /\ drops < MaxDrops                \* there is one to drop
  /\ index' = "none"                                   \* it is gone
  /\ entries' = {}                                     \* and so is what it listed
  /\ drops' = drops + 1                                \* count it
  /\ UNCHANGED <<docs, fresh, indexId, addVars, buildVars, writes, refreshes, fails, errors>>

\* ---- Writers ----

\* Writers keep an index up to date while it fills and once it is ready, but
\* not once its fill has failed.
Maintained == index \in {"filling", "ready"}

\* A document is created.
Create(d) ==
  /\ d \in fresh /\ writes < MaxWrites                 \* a new one
  /\ fresh' = fresh \ {d}                              \* a docID is used once
  /\ docs' = docs \cup {d}                             \* it is stored
  /\ entries' = IF Maintained THEN entries \cup {d} ELSE entries \* and listed, in the same commit
  /\ ever' = [v \in Views |-> ever[v] \cup {d}]        \* a running build may show it or not
  /\ writes' = writes + 1                              \* count it
  /\ UNCHANGED <<index, indexId, addVars, build, last, out, held, always, failedAt,
                 refreshes, fails, drops, errors>>

\* A document is deleted.
Delete(d) ==
  /\ d \in docs /\ writes < MaxWrites                  \* one that is stored
  /\ docs' = docs \ {d}                                \* it goes
  /\ entries' = IF Maintained THEN entries \ {d} ELSE entries \* and so does its entry
  /\ always' = [v \in Views |-> always[v] \ {d}]       \* a running build need not show it now
  /\ writes' = writes + 1                              \* count it
  /\ UNCHANGED <<fresh, index, indexId, addVars, build, last, out, held, ever, failedAt,
                 refreshes, fails, drops, errors>>

\* ---- Builds ----

\* A refresh starts a new build of a view whose last one ended.
Refresh(v) ==
  /\ refreshes < MaxRefresh                            \* it may still happen
  /\ build[v] \in {"done", "failed"}                   \* no build of v is running
  /\ refreshes' = refreshes + 1                        \* count it
  /\ BeginBuild(v)                                     \* from the start
  /\ UNCHANGED <<docs, fresh, indexVars, addVars, writes, fails, drops, errors>>

\* RED: the build gives up on the index, reads everything and sorts it in memory.
SortInMemory(v) ==
  /\ held' = [held EXCEPT ![v] = Cardinality(docs)]    \* every document at once
  /\ out' = [out EXCEPT ![v] = docs]                   \* the output itself is right
  /\ build' = [build EXCEPT ![v] = "done"]             \* and the build completes
  /\ UNCHANGED <<indexVars, last>>                     \* no index involved

\* The build moves to state s and does nothing else.
Go(v, s) ==
  /\ build' = [build EXCEPT ![v] = s]                  \* the new state
  /\ UNCHANGED <<indexVars, last, out, held>>          \* nothing read

\* A build looks at the index, when it starts and whenever it was waiting. It
\* looks and acts in one transaction, so two builds never add two indexes.
Look(v) ==
  /\ build[v] \in {"start", "wait"}                    \* it has not begun reading, or must look again
  /\ \/ /\ index = "none"                              \* there is none: never added, or dropped
        /\ IF OnMissing = "Sort"
           THEN SortInMemory(v)                        \* RED: do without
           ELSE /\ NewIndex                            \* add it
                /\ build' = [build EXCEPT ![v] = "wait"] \* and wait for it
                /\ UNCHANGED <<last, out, held>>       \* keeping the place it had reached
     \/ /\ index = "filling"                           \* it is being filled
        /\ \/ ~WaitForFill /\ Go(v, "page")            \* RED: read it as it is
           \/ WaitForFill /\ build[v] = "start" /\ Go(v, "wait") \* wait; nothing to do until it ends
     \/ index = "ready" /\ Go(v, "page")               \* it can be read
     \/ /\ index = "failed" /\ build[v] = "start"      \* an earlier fill failed, before this build
        /\ \/ /\ OnRetry = "Replace"                   \* the rule: try again
              /\ NewIndex                              \* with a fresh, empty index
              /\ build' = [build EXCEPT ![v] = "wait"] \* and wait for it
              /\ UNCHANGED <<last, out, held>>         \* nothing read yet
           \/ /\ OnRetry = "Resume"                    \* RED: go on filling the failed one
              /\ index' = "filling"                    \* with the entries it had
              /\ build' = [build EXCEPT ![v] = "wait"] \* and wait for it
              /\ UNCHANGED <<indexId, entries, last, out, held>> \* stale entries and all
           \/ OnRetry = "Never" /\ Go(v, "failed")     \* RED: never try again
     \/ /\ index = "failed" /\ build[v] = "wait"       \* the fill this build waited for failed
        /\ \/ OnFailed = "Fail" /\ Go(v, "failed")     \* the rule: the build fails too
           \/ OnFailed = "Sort" /\ SortInMemory(v)     \* RED: do without
           \* RED "Wait": no step at all, so the build hangs
  /\ UNCHANGED <<docs, fresh, addVars, always, ever, failedAt, counts>>

\* A build reads its next page, here one document. The page checks, in its own
\* transaction, that the index is still there and ready; if not, the build
\* looks again, and keeps its place.
Page(v) ==
  /\ build[v] = "page"                                 \* it is reading
  /\ LET usable == index = "ready" \/ (~WaitForFill /\ index = "filling") \* may this page read it?
         rest == {d \in entries : d > last[v]}         \* what the index lists after its place
     IN IF PageCheck /\ ~usable
        THEN Go(v, "wait")                             \* gone or not ready: look again
        ELSE IF rest = {}
        THEN /\ build' = [build EXCEPT ![v] = "done"]  \* the end: the build completes
             /\ held' = [held EXCEPT ![v] = 0]         \* and holds nothing
             /\ UNCHANGED <<indexVars, last, out>>     \* nothing more read
        ELSE \E d \in rest :                           \* otherwise the next in docID order
             /\ \A e \in rest : d <= e                 \* (the lowest)
             /\ out' = [out EXCEPT ![v] = @ \cup {d}]  \* goes into the output
             /\ last' = [last EXCEPT ![v] = d]         \* the build's new place
             /\ held' = [held EXCEPT ![v] = 1]         \* one page in memory
             /\ UNCHANGED <<indexVars, build>>         \* still reading
  /\ UNCHANGED <<docs, fresh, addVars, always, ever, failedAt, counts>>

\* ---- Putting it together ----

\* Any one of the steps above may happen next.
Next ==
  \/ \E v \in Views : AddRead(v) \/ AddCommit(v) \/ AddError(v) \/ AddViewAlone(v)
                      \/ AddIndexAlone(v) \/ Refresh(v) \/ Look(v) \/ Page(v)
  \/ Fill \/ FillFails \/ Drop
  \/ \E d \in Docs : Create(d) \/ Delete(d)

\* The node keeps working: a fill, a look and a page that can happen do happen
\* in the end. Clients, writers, drops and failures need never act.
Fairness ==
  /\ WF_vars(Fill)                                     \* the fill keeps going
  /\ \A v \in Views : WF_vars(Look(v)) /\ WF_vars(Page(v)) \* and so does each build

\* The whole story: the start, then steps, with the node working.
Spec == Init /\ [][Next]_vars /\ Fairness

\* ---- What must hold ----

\* Every variable holds a value of the right kind.
INV_TypeOK ==
  /\ docs \subseteq Docs /\ fresh \subseteq Docs /\ entries \subseteq Docs \* sets of documents
  /\ index \in {"none", "filling", "ready", "failed"}  \* one of its four states
  /\ add \in [Views -> {"idle", "read", "viewOnly", "ok", "refused", "error"}] \* the request states
  /\ dup \in BOOLEAN                                  \* a flag
  /\ build \in [Views -> {"none", "start", "wait", "page", "done", "failed"}]  \* the build states

\* A build never holds more than one page of documents in memory.
INV_OnePage == \A v \in Views : held[v] <= 1

\* A request that returns an error leaves no view behind.
INV_AllOrNothing == \A v \in Views : add[v] \in {"refused", "error"} => v \notin created

\* A valid view is never refused: not for an index another request added first,
\* and not for a source whose indexes users may not change.
INV_ValidAccepted == \A v \in Views : add[v] # "refused"

\* Two requests adding views at once leave one index: no request adds an index
\* while another is already there.
INV_OneIndex == ~dup

\* A completed build shows every document stored throughout it, and none that
\* was already deleted when it began.
INV_BuildComplete ==
  \A v \in Views : build[v] = "done" => always[v] \subseteq out[v] /\ out[v] \subseteq ever[v]

\* A build fails only because a fill failed after it began, so a refresh always
\* gets a new try.
INV_FreshTry == \A v \in Views : build[v] = "failed" => fails > failedAt[v]

\* Every build ends: it completes or fails, and never waits forever.
PROP_BuildEnds ==
  \A v \in Views : build[v] \in {"start", "wait", "page"} ~> build[v] \in {"done", "failed"}
====
