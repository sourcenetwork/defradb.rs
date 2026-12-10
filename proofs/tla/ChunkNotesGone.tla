---- MODULE ChunkNotesGone ----
\* The story: a chunk collection's log lists the chunks that wait for their
\* vectors. Deleting the collection must take the log with it, whichever way a
\* client deletes it, and a transaction may even write an article, purge it and
\* delete the collection in one go. Its notes get their place in the log only
\* when it commits, so nothing inside it can take them out again. So no delete
\* touches the log. A lane of the drain looks for logs whose collection has no
\* version left and drops what they hold, a page at a time. It looks when a
\* delete asks for it, and on each sweep, which covers a delete that asked just
\* before a crash.
\*
\* A collection that comes back (the same schema is added again) gets its old
\* number and its old log. The drop and the writes of the new one race.
\*
\* Who acts: a user who deletes the collection, with or without notes of the
\* same transaction, and adds it again; writers; the lane that drops notes; a
\* crash, which forgets what was asked.
\*
\* What must never happen: a deleted collection's notes stay for ever; a note
\* of a collection that is there is dropped.
\*
\* Code it models:
\*   crates/database/db/src/chunk/embed/gone.rs          plan (Plan), apply (Apply)
\*   crates/database/db/src/chunk/embed/kind.rs          GONE, the target of its own
\*   crates/database/db/src/collection/ops/delete.rs     delete_one_collection (Delete)
\*   crates/database/db/src/collection/ops/version.rs    delete_collection_version_with_txn (Delete)
\*   crates/database/db/src/txn/registry/collections.rs  delete_collections_in_txn_as (Delete)
EXTENDS Naturals, FiniteSets

CONSTANTS
  Where,     \* "Lane": a lane of its own drops the notes | "Inside": the delete drops those it can see (the bug)
  Asks,      \* "On": a delete asks the lane | "Off": only the sweep tells it
  Sweep,     \* "On": the lane also looks on each sweep | "Off": only when asked (the bug)
  Recheck    \* "Validated": the drop reads the versions again, validated | "Plan": it trusts its plan (the bug)

\* Each switch takes one of its values.
ASSUME Where \in {"Lane", "Inside"} /\ Asks \in {"On", "Off"}
ASSUME Sweep \in {"On", "Off"} /\ Recheck \in {"Validated", "Plan"}

VARIABLES
  there,     \* whether the collection has a version
  log,       \* the positions of its notes
  next,      \* the position the next note takes
  asked,     \* whether the lane was asked to look
  planned,   \* the notes the lane is about to drop, none for "no page"
  wrong,     \* whether a note of a collection that is there was dropped
  crashed,   \* whether the crash happened
  dels       \* how many times it was deleted

\* Every variable.
vars == <<there, log, next, asked, planned, wrong, crashed, dels>>

\* The most notes to explore.
Most == 4

\* The collection is there with nothing owed.
Init ==
  /\ there = TRUE /\ log = {} /\ next = 1     \* no note yet
  /\ asked = FALSE /\ planned = {}            \* the lane is idle
  /\ wrong = FALSE                           \* nothing went wrong
  /\ crashed = FALSE /\ dels = 0              \* nothing happened

\* A write owes a chunk.
Write ==
  /\ there /\ next <= Most                    \* a collection that is there
  /\ log' = log \cup {next}                   \* one more note
  /\ next' = next + 1                         \* at the next position
  /\ UNCHANGED <<there, asked, planned, wrong, crashed, dels>>

\* A transaction deletes the collection. `own` says whether it also wrote an
\* article and purged it: its note gets its place as it commits.
Delete(own) ==
  /\ there /\ dels < 2                        \* a bounded number of times
  /\ own => next <= Most                      \* room for its note
  /\ there' = FALSE                           \* no version is left
  /\ log' = (IF Where = "Inside" THEN {} ELSE log) \cup (IF own THEN {next} ELSE {})   \* the bug drops what it sees
  /\ next' = IF own THEN next + 1 ELSE next
  /\ asked' = (asked \/ (Where = "Lane" /\ Asks = "On"))   \* its commit asks the lane
  /\ dels' = dels + 1
  /\ UNCHANGED <<planned, wrong, crashed>>

\* The same schema is added again, with the same number and log.
Add ==
  /\ ~there                                   \* it is gone
  /\ there' = TRUE                            \* and back
  /\ UNCHANGED <<log, next, asked, planned, wrong, crashed, dels>>

\* The lane finds the log of a collection with no version and plans its notes.
Plan ==
  /\ Where = "Lane"                           \* the design
  /\ planned = {}                             \* it is idle
  /\ asked \/ Sweep = "On"                    \* it was asked, or it sweeps
  /\ ~there /\ log # {}                       \* a log nobody owns
  /\ planned' = log                           \* the page
  /\ asked' = FALSE                           \* the request is served
  /\ UNCHANGED <<there, log, next, wrong, crashed, dels>>

\* The lane looks and finds nothing to drop.
Look ==
  /\ Where = "Lane" /\ planned = {} /\ asked  \* asked,
  /\ there \/ log = {}                        \* with nothing to do
  /\ asked' = FALSE                           \* the request is served
  /\ UNCHANGED <<there, log, next, planned, wrong, crashed, dels>>

\* The page drops its notes, unless the collection came back: a validated read
\* of the versions makes the transaction lose to that, and it runs again and
\* leaves the log alone.
Apply ==
  /\ planned # {}                             \* a page is planned
  /\ IF Recheck = "Validated" /\ there
     THEN UNCHANGED <<log, wrong>>            \* it is back: the notes stay
     ELSE /\ log' = log \ planned             \* the planned notes go
          /\ wrong' = (wrong \/ (there /\ log \cap planned # {}))   \* the bug: they were somebody's
  /\ planned' = {}                            \* the page is over
  /\ UNCHANGED <<there, next, asked, crashed, dels>>

\* A crash forgets the request and the page.
Crash ==
  /\ ~crashed                                 \* once
  /\ crashed' = TRUE
  /\ asked' = FALSE /\ planned' = {}          \* both lived in memory
  /\ UNCHANGED <<there, log, next, wrong, dels>>

\* Any one step happens next.
Next == Write \/ Delete(TRUE) \/ Delete(FALSE) \/ Add \/ Plan \/ Look \/ Apply \/ Crash

\* The lane keeps going.
Spec == Init /\ [][Next]_vars /\ WF_vars(Plan) /\ WF_vars(Apply)

\* Every value stays in its range.
INV_TypeOK ==
  /\ there \in BOOLEAN /\ log \subseteq 1..Most /\ next \in 1..(Most + 1)   \* the collection and its log
  /\ asked \in BOOLEAN /\ planned \subseteq 1..Most                       \* the lane
  /\ wrong \in BOOLEAN /\ crashed \in BOOLEAN                            \* flags
  /\ dels \in 0..2                                                        \* a count

\* No note of a collection that is there is dropped.
INV_OnlyGone == ~wrong

\* The log of a collection that stays deleted empties.
PROP_NotesGo == [](~there => <>(there \/ log = {}))
====
