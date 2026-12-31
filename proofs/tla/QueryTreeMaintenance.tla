---- MODULE QueryTreeMaintenance ----
\* The story: a node keeps, for each registered sync query, a prolly tree of
\* the live documents that match the query's filter, each with its heads.
\* Writers never touch the tree. A write reads the collection's registrations
\* in its own transaction and leaves one note per registered query in that
\* query's log. One drain applies the notes: for each noted document it reads
\* the document as it is now and puts it in the tree, or takes it out. A newly
\* registered query first backfills: it reads every document once, from a
\* snapshot taken after the registration. A purged document has lost the
\* mapping from its short ID to its ID, so the drain finds its ID in the
\* query's member index, which lists the documents in the tree.
\* Registration refuses the collections whose creates, updates and deletes
\* note nothing: views, embedded types and `@dagless` collections
\* (refuse_unnoted in crates/database/db/src/sync_query/api.rs).
\*
\* The drain works in pages: it plans a page on a snapshot (reads the log or
\* the documents and decides each entry), then applies it in a transaction
\* that checks the query's root record has not moved since the plan. Every
\* applied page moves the record's generation, even one that leaves the tree
\* as it was. A schema change that migrates documents (a lens, an activated
\* version) changes whether they match without any write noting them, so it
\* restarts every backfill of the collection and moves the generation too.
\*
\* A removed query stops being noted at once; the drain then cleans it up:
\* it deletes the query's member index and log entries, publishes no roots,
\* clears its root record and backfill marker, and drops its registration. A
\* tree page planned before the removal must not apply after it: its apply
\* checks the query is still registered and not removing. Without that check a
\* page can put documents back into a tree whose query is gone.
\*
\* A truncate marks and deletes the collection's documents in chunks, noting
\* each one, then clears the collection's remaining data. A document created
\* while the truncate is running also loses its data to the truncate's prefix
\* delete, so the truncate notes the documents it finds still present at the
\* end; without that note a document already drained into the tree would
\* stay there.
\*
\* A standalone field merge changes a document's value, and so whether it
\* matches, without moving its composite heads. The field merge notes the
\* document itself, because the head commit's note never runs for it.
\*
\* Who acts: one writer at a time, which reads the registrations when it
\* begins and commits later; a user who registers or removes queries; drains
\* that plan and apply pages concurrently; a user who migrates the collection;
\* and a truncate that takes a snapshot of documents and finishes later while
\* writers may still commit.
\*
\* What can happen: a write races a registration or a removal; a merge changes
\* a document's heads without changing any field; a standalone field merge
\* changes a field without changing its heads; a document is purged; two
\* queries sit on one collection; a drain applies a page between another
\* drain's plan and apply; a migration lands between a plan and its apply; a
\* query is removed between a plan and its apply; a document is created
\* between a truncate's start and finish.
\*
\* What must never happen: once every write has committed and the drain has
\* applied every note, finished every backfill and every removal, a query's
\* tree differs from the live documents that match it, at their current
\* heads; nor may a removed query keep tree, member or log entries or a root
\* record.
\*
\* Code it models:
\*   crates/database/db/src/sync_query/note.rs      note (the validated read of the
\*                                                  registrations, one blind append
\*                                                  per query's own log)
\*   crates/database/db/src/sync_query/registry.rs  Registry::load (the key every
\*                                                  writer reads)
\*   crates/database/db/src/sync_query/drain/plan.rs     plan (the backfill
\*                                                  pages, run before the log, then
\*                                                  the log's pages, or a removal's
\*                                                  cleanup page)
\*   crates/database/db/src/sync_query/drain/resolve.rs  resolve (each noted
\*                                                  document as it is now; a purged
\*                                                  one through the member index)
\*   crates/database/db/src/sync_query/drain/apply.rs    prepare, apply (check the
\*                                                  root record and that the query
\*                                                  is still active, edit the tree,
\*                                                  write the member index,
\*                                                  truncate the log, clear a
\*                                                  removed query's keys and
\*                                                  registration)
\*   crates/database/db/src/sync_query/record.rs    RootRecord::moved_to (every
\*                                                  applied page moves the
\*                                                  generation)
\*   crates/database/db/src/sync_query/version.rs   restart_backfills (a migration
\*                                                  restarts the backfill and moves
\*                                                  the generation)
\*   crates/database/db/src/sync_query/api.rs       DB::add_sync_query (registration),
\*                                                  DB::remove_sync_query (marks the
\*                                                  query removing)
\*   crates/database/db/src/block/heads/document.rs      commit (the note at every
\*                                                  head change, not only where a
\*                                                  field changed)
\*   crates/database/db/src/merge/merge_handler/field.rs  merge_field_in_txn_merge,
\*                                                  note_field_merge (a standalone
\*                                                  field merge notes without a head
\*                                                  change)
\*   crates/database/db/src/collection/ops/truncate/all.rs truncate_documents,
\*                                                  truncate_metadata_in,
\*                                                  note_created_during_truncate (a
\*                                                  truncate notes what it removes)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  Docs,                     \* the documents of the collection
  Queries,                  \* the queries that may be registered on it
  MaxWrites,                \* how many writes commit in all
  NoteHeadsOnly,            \* TRUE: a merge that only moves the heads is noted; FALSE: only one that changes a field
  PerQueryLog,              \* TRUE: each query has its own log; FALSE: the queries share one
  MemberIndex,              \* TRUE: the drain finds a purged document through the member index; FALSE: it cannot
  ValidatedRegistration,    \* TRUE: a write's read of the registrations is validated; FALSE: it is not
  Drains,                   \* the drains that plan and apply pages concurrently
  MaxMigrations,            \* how many migrations happen in all
  Generation,               \* TRUE: an apply checks the root record's generation; FALSE: only the tree's root
  RestartOnMigrate,         \* TRUE: a migration restarts the backfills; FALSE: it does not
  RestartMovesGeneration,   \* TRUE: a restart moves the generation; FALSE: it leaves it
  Removals,                 \* TRUE: users remove queries and the drain cleans them up
  CleanupClearsTree,        \* TRUE: cleanup clears the tree, member index, log, fill and record; FALSE: it leaves them
  ApplyChecksRemoving,      \* TRUE: a tree page applies only while its query is registered and not removing; FALSE: it does not check
  CleanupDropsRegistration, \* TRUE: cleanup drops the query from the registry; FALSE: it leaves it active
  Truncates,                \* TRUE: truncates run
  FieldMergeNotes,          \* TRUE: a standalone field merge notes the document; FALSE: it leaves no note
  NoteCreatedDuringTruncate \* TRUE: a truncate notes every document still present at its end; FALSE: only those collected at its start

\* There is a document to write and a query to register.
ASSUME Docs /= {} /\ Queries /= {}
\* The writers stop eventually.
ASSUME MaxWrites \in Nat
\* Each switch is on or off.
ASSUME NoteHeadsOnly \in BOOLEAN /\ PerQueryLog \in BOOLEAN
ASSUME MemberIndex \in BOOLEAN /\ ValidatedRegistration \in BOOLEAN
ASSUME Generation \in BOOLEAN /\ RestartOnMigrate \in BOOLEAN /\ RestartMovesGeneration \in BOOLEAN
ASSUME Removals \in BOOLEAN /\ CleanupClearsTree \in BOOLEAN /\ ApplyChecksRemoving \in BOOLEAN
ASSUME CleanupDropsRegistration \in BOOLEAN /\ Truncates \in BOOLEAN
ASSUME FieldMergeNotes \in BOOLEAN /\ NoteCreatedDuringTruncate \in BOOLEAN
\* There is a drain, and the migrations stop eventually.
ASSUME Drains /= {} /\ MaxMigrations \in Nat

\* What a write can do to one document.
Ops == {"create_in", "create_out", "update_in", "update_out", "merge_heads", "merge_field", "delete", "purge"}

\* What a tree holds for a document with no entry: a number no heads reach.
Out == MaxWrites + 1

\* The log every query reads when they share one.
Shared == CHOOSE q \in Queries : TRUE

VARIABLES
  present,      \* present[d]: the document is live (created and not deleted)
  mapped,       \* mapped[d]: its short ID still maps to its ID (a purge or truncate drops it)
  matches,      \* matches[d]: its current value matches the filter
  heads,        \* heads[d]: a counter standing for its merged heads; every write moves it except a field merge
  reg,          \* the queries registered: the key every writer reads
  used,         \* used[q]: q's registration slot has been taken once and never reused
  removing,     \* removing[q]: q was removed by its user and cleanup has not run yet
  cleanup,      \* the cleanup page planned for a removed query, or inactive
  logs,         \* logs[q]: the documents noted for q, oldest first
  filling,      \* filling[q]: q's backfill has not run yet
  tree,         \* tree[q][d]: what q's tree holds for d
  member,       \* member[q]: the documents q's member index lists
  pending,      \* the writer in flight, {[d, op, saw]} with the active registrations it read, or {}
  writes,       \* how many writes have committed
  gen,          \* gen[q]: the generation in q's root record
  pages,        \* pages[k]: the page drain k planned and has not applied, or {}
  migrations,   \* how many migrations have happened
  truncating,   \* a truncate has collected its documents and has not finished
  collected     \* the documents the running truncate collected at its start

\* Every variable, for stuttering.
vars == <<present, mapped, matches, heads, reg, used, removing, cleanup, logs, filling, tree,
          member, pending, writes, gen, pages, migrations, truncating, collected>>

\* The variables only the drains and migrations touch.
drainVars == <<gen, pages, migrations, truncating, collected>>

\* The queries writes note: registered and not being removed.
Active == {q \in Queries : q \in reg /\ ~removing[q]}

\* What q's tree should hold for d: its heads if it is live, still mapped and
\* matching, otherwise nothing.
Desired(d) == IF present[d] /\ mapped[d] /\ matches[d] THEN heads[d] ELSE Out

\* The log a note for q goes to: q's own, or the shared one.
LogOf(q) == IF PerQueryLog THEN q ELSE Shared

\* Every variable stays in its range.
TypeOK ==
  /\ present \in [Docs -> BOOLEAN]                          \* live or not
  /\ mapped \in [Docs -> BOOLEAN]                           \* mapped or not
  /\ matches \in [Docs -> BOOLEAN]                          \* matching or not
  /\ heads \in [Docs -> 0..MaxWrites]                       \* moved once per write at most
  /\ reg \subseteq Queries                                  \* some queries registered
  /\ used \subseteq Queries                                 \* registration slots taken
  /\ removing \in [Queries -> BOOLEAN]                      \* marked for cleanup or not
  /\ cleanup.active \in BOOLEAN /\ cleanup.q \in Queries   \* a cleanup page if active
  /\ cleanup.members \subseteq Docs /\ cleanup.log \in Nat \* what it read
  /\ cleanup.last \in BOOLEAN                           \* its planned last page or not
  /\ logs \in [Queries -> Seq(Docs)]                        \* each log lists documents
  /\ filling \in [Queries -> BOOLEAN]                       \* backfill owed or not
  /\ tree \in [Queries -> [Docs -> 0..Out]]                 \* each entry's heads, or Out for none
  /\ member \in [Queries -> SUBSET Docs]                    \* the listed documents
  /\ writes \in 0..MaxWrites                                \* bounded
  /\ gen \in [Queries -> Nat]                               \* a counter per root record
  /\ migrations \in 0..MaxMigrations                       \* bounded
  /\ truncating \in BOOLEAN                                 \* a truncate in progress or not
  /\ collected \subseteq Docs                               \* its starting document set

\* No document, no query, no write.
Init ==
  /\ present = [d \in Docs |-> FALSE]                       \* nothing created
  /\ mapped = [d \in Docs |-> FALSE]                        \* nothing mapped
  /\ matches = [d \in Docs |-> FALSE]                       \* nothing matches
  /\ heads = [d \in Docs |-> 0]                             \* no head yet
  /\ reg = {}                                               \* nothing registered
  /\ used = {}                                              \* no slot taken
  /\ removing = [q \in Queries |-> FALSE]                   \* nothing being removed
  /\ cleanup = [active |-> FALSE, q |-> CHOOSE q \in Queries : TRUE, members |-> {}, log |-> 0, last |-> FALSE]   \* no cleanup page planned
  /\ logs = [q \in Queries |-> <<>>]                        \* every log empty
  /\ filling = [q \in Queries |-> FALSE]                    \* no backfill owed
  /\ tree = [q \in Queries |-> [d \in Docs |-> Out]]        \* every tree empty
  /\ member = [q \in Queries |-> {}]                        \* every member index empty
  /\ pending = {}                                           \* no writer in flight
  /\ writes = 0                                             \* nothing written
  /\ gen = [q \in Queries |-> 0]                            \* every record at its first generation
  /\ pages = [k \in Drains |-> {}]                          \* no page planned
  /\ migrations = 0                                         \* nothing migrated
  /\ truncating = FALSE                                     \* no truncate running
  /\ collected = {}                                         \* no documents collected

\* Whether `op` can apply to d as it is now.
Allowed(d, op) ==
  CASE op \in {"create_in", "create_out"} -> ~present[d] /\ ~mapped[d]   \* a new document
    [] op = "purge" -> mapped[d]                                         \* a stored one, live or deleted
    [] OTHER -> present[d]                                               \* a live one

\* A writer begins a write of d: it reads the registrations, in its own
\* transaction, and remembers which queries were active and not removing.
Begin(d, op) ==
  /\ pending = {} /\ writes < MaxWrites                     \* one writer at a time, with writes left
  /\ Allowed(d, op)                                         \* the write makes sense
  /\ pending' = {[d |-> d, op |-> op, saw |-> Active]}      \* what it read
  /\ UNCHANGED <<present, mapped, matches, heads, reg, used, removing, cleanup, logs, filling,
                 tree, member, writes>>
  /\ UNCHANGED drainVars

\* The document's state after `op`.
NewPresent(d, op) == IF op \in {"create_in", "create_out"} THEN TRUE
                     ELSE IF op \in {"delete", "purge"} THEN FALSE ELSE present[d]
NewMapped(d, op) == IF op \in {"create_in", "create_out"} THEN TRUE
                    ELSE IF op = "purge" THEN FALSE ELSE mapped[d]
NewMatches(d, op) == IF op \in {"create_in", "update_in"} THEN TRUE
                     ELSE IF op \in {"create_out", "update_out"} THEN FALSE
                     ELSE IF op = "merge_field" THEN ~matches[d] ELSE matches[d]

\* Whether the write leaves notes: every write does, except, with the bug, a
\* merge that only moves the heads, and a standalone field merge with its bug.
Notes(op) == (NoteHeadsOnly \/ op /= "merge_heads")
             /\ (FieldMergeNotes \/ op /= "merge_field")

\* The writer commits. With a validated read, a registration or removal that
\* committed since it began makes it run again instead: it ends here, and a
\* fresh Begin reads the new registrations.
Commit == \E w \in pending :                               \* a writer in flight
  /\ IF ValidatedRegistration /\ w.saw /= Active
     THEN /\ pending' = {}                                  \* the attempt aborts and writes nothing
          /\ UNCHANGED <<present, mapped, matches, heads, logs, writes, reg, used, removing,
                         cleanup, filling, tree, member>>
     ELSE LET d == w.d
              op == w.op
          IN /\ present' = [present EXCEPT ![d] = NewPresent(d, op)]   \* the document changes
             /\ mapped' = [mapped EXCEPT ![d] = NewMapped(d, op)]      \* a purge drops the mapping
             /\ matches' = [matches EXCEPT ![d] = NewMatches(d, op)]   \* its value changes
             /\ heads' = IF op = "merge_field"
                         THEN heads                                \* a standalone field merge keeps the heads
                         ELSE [heads EXCEPT ![d] = writes + 1]     \* every other write moves the heads
             /\ logs' = IF Notes(op)
                        THEN [q \in Queries |->
                                IF \E r \in w.saw : LogOf(r) = q
                                THEN Append(logs[q], d)                \* one note per log an active query reads
                                ELSE logs[q]]
                        ELSE logs                                      \* the bug: no note
             /\ writes' = writes + 1                                   \* one more write
             /\ pending' = {}                                          \* the writer is done
             /\ UNCHANGED <<reg, used, removing, cleanup, filling, tree, member>>
  /\ UNCHANGED drainVars

\* A user registers q: from now on writers note it, and its backfill is owed.
Register(q) ==
  /\ q \notin used /\ q \notin reg                            \* a fresh query, not registered
  /\ reg' = reg \cup {q}                                    \* every writer reads it from now on
  /\ used' = used \cup {q}                                  \* its slot stays taken
  /\ removing' = [removing EXCEPT ![q] = FALSE]             \* it is active
  /\ filling' = [filling EXCEPT ![q] = TRUE]                \* the backfill comes first
  /\ UNCHANGED <<present, mapped, matches, heads, logs, tree, member, pending, writes, cleanup>>
  /\ UNCHANGED drainVars

\* A user removes q: writers stop noting it at once and cleanup is owed.
Remove(q) ==
  /\ Removals                                               \* removals enabled
  /\ q \in reg /\ ~removing[q]                              \* an active registration
  /\ removing' = [removing EXCEPT ![q] = TRUE]              \* mark it for cleanup
  /\ UNCHANGED <<present, mapped, matches, heads, reg, used, cleanup, logs, filling, tree,
                 member, pending, writes>>
  /\ UNCHANGED drainVars

\* The drain plans the cleanup page of q, a query being removed, on the current
\* snapshot: it reads a page (one key here; the page size is abstracted) of q's
\* member keys and log entries and remembers what it read and whether that page
\* was the last (nothing left after it).
PlanCleanup(q) ==
  /\ ~cleanup.active                                        \* one cleanup page at a time
  /\ q \in reg /\ removing[q]                               \* a query being removed
  /\ LET members == IF member[q] = {} THEN {} ELSE {CHOOSE d \in member[q] : TRUE}   \* the member page
         log == IF Len(logs[q]) = 0 THEN 0 ELSE 1        \* the log page
     IN cleanup' = [active |-> TRUE, q |-> q, members |-> members, log |-> log,
                    last |-> members = member[q] /\ log = Len(logs[q])]   \* what it read and whether it is the last
  /\ UNCHANGED <<present, mapped, matches, heads, reg, used, removing, logs, filling, tree,
                 member, pending, writes, gen, pages, migrations, truncating, collected>>

\* The drain applies the cleanup page of q: it deletes the member keys and log
\* entries it read. Only the last page, the one planned with nothing left, clears
\* q's tree, root record and backfill marker and drops its registration. With
\* the bugs the last page may leave the tree or record behind, or leave the
\* registration active over an empty tree.
ApplyCleanup ==
  /\ cleanup.active                                          \* a cleanup page is planned
  /\ cleanup' = [cleanup EXCEPT !.active = FALSE]            \* it is applied
  /\ LET q == cleanup.q
     IN /\ member' = [member EXCEPT ![q] = member[q] \ cleanup.members]   \* delete the member keys it read
        /\ logs' = [logs EXCEPT ![q] = SubSeq(logs[q], cleanup.log + 1, Len(logs[q]))]   \* truncate the entries it read
        /\ IF cleanup.last
           THEN /\ IF CleanupClearsTree
                   THEN /\ tree' = [tree EXCEPT ![q] = [d \in Docs |-> Out]]   \* empty tree
                        /\ filling' = [filling EXCEPT ![q] = FALSE]            \* no backfill owed
                        /\ gen' = [gen EXCEPT ![q] = 0]                        \* root record cleared
                   ELSE /\ UNCHANGED <<tree, filling, gen>>                   \* the bug: keys left behind
                /\ reg' = IF CleanupDropsRegistration THEN reg \ {q} ELSE reg  \* drop the registration unless the bug
                /\ removing' = [removing EXCEPT ![q] = FALSE]     \* cleanup is done with it
           ELSE /\ UNCHANGED <<tree, filling, gen, reg, removing>>   \* more pages to clean up
  /\ UNCHANGED <<present, mapped, matches, heads, used, pending, writes, pages, migrations,
                 truncating, collected>>

\* What q's drain puts in the tree for a noted d: d as it is now. A purged
\* document is found through the member index and taken out; without the
\* member index the drain cannot name it, so its entry stays.
Applied(q, d) ==
  IF mapped[d] \/ (MemberIndex /\ d \in member[q])
  THEN Desired(d)                                           \* the document as it is now
  ELSE tree[q][d]                                           \* the bug: an entry nobody can name

\* The documents q's log notes now.
Noted(q) == {logs[LogOf(q)][i] : i \in 1..Len(logs[LogOf(q)])}

\* Drain k plans a page of q on the current snapshot. A backfill page comes
\* first: every document as it is now. Otherwise a log page: every noted
\* document resolved now. A query being removed is not planned a tree page.
\* The page keeps the record it planned against (the generation and the
\* tree) and how many log entries it read.
Plan(k, q) ==
  /\ pages[k] = {}                                          \* drain k is free
  /\ q \in reg /\ ~removing[q]                              \* q is a registered active query
  /\ filling[q] \/ logs[LogOf(q)] /= <<>>                   \* something is owed
  /\ pages' = [pages EXCEPT ![k] = {[
        q |-> q,                                            \* the query
        fill |-> filling[q],                                \* a backfill page or a log page
        read |-> IF filling[q] THEN 0 ELSE Len(logs[LogOf(q)]),   \* the log entries it read
        gen |-> gen[q],                                     \* the generation it planned against
        base |-> tree[q],                                   \* the tree it planned against
        vals |-> IF filling[q]
                 THEN [d \in Docs |-> Desired(d)]           \* every document as it is now
                 ELSE [d \in Docs |-> IF d \in Noted(q)
                                      THEN Applied(q, d)    \* each noted one resolved now
                                      ELSE tree[q][d]]]}]   \* the rest as they are
  /\ UNCHANGED <<present, mapped, matches, heads, reg, used, removing, cleanup, logs, filling,
                 tree, member, pending, writes, gen, migrations, truncating, collected>>

\* Whether the record still is what page p planned against: its generation
\* or, with the bug, only its tree's root, which an apply that changed
\* nothing leaves as it was.
Unmoved(p) == IF Generation THEN gen[p.q] = p.gen ELSE tree[p.q] = p.base

\* Drain k applies its page. When the record moved, the page is dropped and
\* planned again. When the query was removed or is being removed, the page is
\* dropped too unless the check is broken. Otherwise the tree and the member
\* index change together, the backfill is done or the log entries the page
\* read are truncated, and the generation moves, all in one commit.
Apply(k) == \E p \in pages[k] :                           \* the page drain k planned
  /\ pages' = [pages EXCEPT ![k] = {}]                      \* drain k is free again
  /\ IF Unmoved(p) /\ (p.fill => filling[p.q])
        /\ (~ApplyChecksRemoving \/ (p.q \in reg /\ ~removing[p.q]))
     THEN /\ tree' = [tree EXCEPT ![p.q] = p.vals]          \* the planned tree
          /\ member' = [member EXCEPT ![p.q] = {d \in Docs : p.vals[d] /= Out}]   \* listed as in it
          /\ filling' = IF p.fill THEN [filling EXCEPT ![p.q] = FALSE] ELSE filling   \* backfill done
          /\ logs' = IF p.fill THEN logs
                     ELSE [logs EXCEPT ![LogOf(p.q)] =
                            SubSeq(logs[LogOf(p.q)], p.read + 1, Len(logs[LogOf(p.q)]))]   \* the read entries truncated
          /\ gen' = [gen EXCEPT ![p.q] = gen[p.q] + 1]       \* every applied page moves it
     ELSE UNCHANGED <<tree, member, filling, logs, gen>>     \* the record moved or q is gone: plan again
  /\ UNCHANGED <<present, mapped, matches, heads, reg, used, removing, cleanup, pending, writes,
                 migrations, truncating, collected>>

\* A migration changes whether live document d matches, and no write notes
\* it. It restarts every registered query's backfill, which moves the
\* generation.
Migrate(d) ==
  /\ migrations < MaxMigrations /\ present[d]              \* a live document, migrations left
  /\ matches' = [matches EXCEPT ![d] = ~matches[d]]         \* the migrated value matches or not
  /\ filling' = IF RestartOnMigrate
                THEN [q \in Queries |-> filling[q] \/ (q \in reg /\ ~removing[q])]   \* every active backfill owed again
                ELSE filling                                \* the bug: nothing restarts
  /\ gen' = IF RestartOnMigrate /\ RestartMovesGeneration
            THEN [q \in Queries |-> IF q \in reg /\ ~removing[q] THEN gen[q] + 1 ELSE gen[q]]   \* the active records move
            ELSE gen                                        \* the bug: they stay
  /\ migrations' = migrations + 1                           \* one more migration
  /\ UNCHANGED <<present, mapped, heads, reg, used, removing, cleanup, logs, tree, member,
                 pending, writes, pages, truncating, collected>>

\* A truncate starts: it collects every document stored now, and writers may
\* still commit while it runs.
BeginTruncate ==
  /\ Truncates                                              \* truncates enabled
  /\ ~truncating                                            \* one truncate at a time
  /\ truncating' = TRUE                                     \* the truncate is in progress
  /\ collected' = {d \in Docs : present[d] \/ mapped[d]}    \* the documents it collected at its start
  /\ UNCHANGED <<present, mapped, matches, heads, reg, used, removing, cleanup, logs, filling,
                 tree, member, pending, writes, gen, pages, migrations>>

\* A sequence of the documents in a set, each once, in arbitrary order.
RECURSIVE NoteSeq(_)
\* Every document of the set, one after the other.
NoteSeq(S) ==
  IF S = {} THEN <<>>                                       \* no document left
  ELSE LET d == CHOOSE x \in S : TRUE                       \* pick one document of the set
       IN <<d>> \o NoteSeq(S \ {d})                         \* it, then the rest

\* A truncate finishes: it removes every document's data and mapping, and notes
\* for each active query the documents it removes. The correct code notes all
\* documents still present at the end, including ones created while the
\* truncate ran; the bug notes only the documents it collected at its start.
FinishTruncate ==
  /\ Truncates                                              \* truncates enabled
  /\ truncating                                             \* a truncate is running
  /\ truncating' = FALSE                                    \* it is done
  /\ collected' = {}                                        \* forget its snapshot
  /\ LET R == {d \in Docs : present[d] \/ mapped[d]}        \* every document with stored data now
         noted == IF NoteCreatedDuringTruncate THEN R ELSE (R \cap collected)
     IN /\ present' = [d \in Docs |-> FALSE]                \* every document's data is gone
        /\ mapped' = [d \in Docs |-> FALSE]                 \* every mapping is dropped
        /\ logs' = [q \in Queries |->
             IF noted /= {} /\ \E r \in Active : LogOf(r) = q
             THEN logs[q] \o NoteSeq(noted)                 \* note them in the log of each active query
             ELSE logs[q]]
  /\ UNCHANGED <<matches, heads, reg, used, removing, cleanup, filling, tree, member, pending,
                 writes, gen, pages, migrations>>

\* Any one step happens next.
Next ==
  \/ \E d \in Docs, op \in Ops : Begin(d, op)               \* a write begins
  \/ Commit                                                 \* or commits
  \/ \E q \in Queries : Register(q)                         \* a registration
  \/ \E q \in Queries : Remove(q)                           \* a removal
  \/ \E q \in Queries : PlanCleanup(q)                      \* a removal's cleanup page is planned
  \/ ApplyCleanup                                           \* or applied
  \/ \E k \in Drains, q \in Queries : Plan(k, q)            \* a drain plans a page
  \/ \E k \in Drains : Apply(k)                             \* or applies it
  \/ \E d \in Docs : Migrate(d)                             \* a migration
  \/ BeginTruncate                                          \* a truncate starts
  \/ FinishTruncate                                         \* or finishes

\* Start in Init and take any steps.
Spec == Init /\ [][Next]_vars

\* Every value stays in its range.
INV_TypeOK == TypeOK

\* Nothing is left to do: no writer in flight, no page planned, no truncate
\* running, no query being removed, no backfill owed, every log empty.
Quiet ==
  /\ pending = {}                                           \* no writer in flight
  /\ \A k \in Drains : pages[k] = {}                        \* no page planned
  /\ ~truncating                                            \* no truncate running
  /\ ~cleanup.active                                        \* no cleanup page planned
  /\ \A q \in reg : ~filling[q] /\ ~removing[q]             \* backfills done and removals finished
  /\ \A q \in Queries : logs[q] = <<>>                      \* every note applied

\* Once nothing is left to do, every registered query's tree holds exactly the
\* live documents that match, at their current heads.
INV_TreeExact ==
  Quiet => \A q \in reg : \A d \in Docs : tree[q][d] = Desired(d)

\* The member index lists only documents in the tree; while q is active and not
\* being removed, it lists exactly the documents in the tree.
INV_MemberMatchesTree ==
  \A q \in Queries :
    /\ member[q] \subseteq {d \in Docs : tree[q][d] /= Out}
    /\ q \in reg /\ ~removing[q] => member[q] = {d \in Docs : tree[q][d] /= Out}

\* A query that is not registered has no tree entries, member entries, logs,
\* root record or owed backfill left behind.
INV_RemovedCleared ==
  \A q \in Queries : q \notin reg =>
    /\ tree[q] = [d \in Docs |-> Out]
    /\ member[q] = {}
    /\ logs[q] = <<>>
    /\ ~filling[q]
    /\ gen[q] = 0

====
