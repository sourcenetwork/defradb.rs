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
\*
\* The drain works in pages: it plans a page on a snapshot (reads the log or
\* the documents and decides each entry), then applies it in a transaction
\* that checks the query's root record has not moved since the plan. Every
\* applied page moves the record's generation, even one that leaves the tree
\* as it was. A schema change that migrates documents (a lens, an activated
\* version) changes whether they match without any write noting them, so it
\* restarts every backfill of the collection and moves the generation too.
\*
\* Who acts: one writer at a time, which reads the registrations when it
\* begins and commits later; a user who registers queries; two drains that
\* plan and apply pages concurrently; a user who migrates the collection.
\*
\* What can happen: a write races a registration; a merge changes a
\* document's heads without changing any field; a document is purged; two
\* queries sit on one collection; a drain applies a page between another
\* drain's plan and apply; a migration lands between a plan and its apply.
\*
\* What must never happen: once every write has committed and the drain has
\* applied every note and finished every backfill, a query's tree differs
\* from the live documents that match it, at their current heads.
\*
\* Code it models:
\*   crates/database/db/src/sync_query/note.rs      note (the validated read of the
\*                                                  registrations, one blind append
\*                                                  per query's own log)
\*   crates/database/db/src/sync_query/registry.rs  Registry::load (the key every
\*                                                  writer reads)
\*   crates/database/db/src/sync_query/drain/plan.rs     plan (the backfill
\*                                                  pages, run before the log, then
\*                                                  the log's pages)
\*   crates/database/db/src/sync_query/drain/resolve.rs  resolve (each noted
\*                                                  document as it is now; a purged
\*                                                  one through the member index)
\*   crates/database/db/src/sync_query/drain/apply.rs    prepare, apply (check the
\*                                                  root record, edit the tree,
\*                                                  write the member index,
\*                                                  truncate the log)
\*   crates/database/db/src/sync_query/record.rs    RootRecord::moved_to (every
\*                                                  applied page moves the
\*                                                  generation)
\*   crates/database/db/src/sync_query/version.rs   restart_backfills (a migration
\*                                                  restarts the backfill and moves
\*                                                  the generation)
\*   crates/database/db/src/block/heads/document.rs      commit (the note at every
\*                                                  head change, not only where a
\*                                                  field changed)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  Docs,                   \* the documents of the collection
  Queries,                \* the queries that may be registered on it
  MaxWrites,              \* how many writes commit in all
  NoteHeadsOnly,          \* TRUE: a merge that only moves the heads is noted; FALSE: only one that changes a field
  PerQueryLog,            \* TRUE: each query has its own log; FALSE: the queries share one
  MemberIndex,            \* TRUE: the drain finds a purged document through the member index; FALSE: it cannot
  ValidatedRegistration,  \* TRUE: a write's read of the registrations is validated; FALSE: it is not
  Drains,                 \* the drains that plan and apply pages concurrently
  MaxMigrations,          \* how many migrations happen in all
  Generation,             \* TRUE: an apply checks the root record's generation; FALSE: only the tree's root
  RestartOnMigrate,       \* TRUE: a migration restarts the backfills; FALSE: it does not
  RestartMovesGeneration  \* TRUE: a restart moves the generation; FALSE: it leaves it

\* There is a document to write and a query to register.
ASSUME Docs /= {} /\ Queries /= {}
\* The writers stop eventually.
ASSUME MaxWrites \in Nat
\* Each switch is on or off.
ASSUME NoteHeadsOnly \in BOOLEAN /\ PerQueryLog \in BOOLEAN
ASSUME MemberIndex \in BOOLEAN /\ ValidatedRegistration \in BOOLEAN
ASSUME Generation \in BOOLEAN /\ RestartOnMigrate \in BOOLEAN /\ RestartMovesGeneration \in BOOLEAN
\* There is a drain, and the migrations stop eventually.
ASSUME Drains /= {} /\ MaxMigrations \in Nat

\* What a write can do to one document.
Ops == {"create_in", "create_out", "update_in", "update_out", "merge_heads", "delete", "purge"}

\* What a tree holds for a document with no entry: a number no heads reach.
Out == MaxWrites + 1

\* The log every query reads when they share one.
Shared == CHOOSE q \in Queries : TRUE

VARIABLES
  present,      \* present[d]: the document is live (created and not deleted)
  mapped,       \* mapped[d]: its short ID still maps to its ID (a purge drops it)
  matches,      \* matches[d]: its current value matches the filter
  heads,        \* heads[d]: a counter standing for its merged heads; every write moves it
  reg,          \* the queries registered: the key every writer reads
  logs,         \* logs[q]: the documents noted for q, oldest first
  filling,      \* filling[q]: q's backfill has not run yet
  tree,         \* tree[q][d]: what q's tree holds for d
  member,       \* member[q]: the documents q's member index lists
  pending,      \* the writer in flight, {[d, op, saw]} with the registrations it read, or {}
  writes,       \* how many writes have committed
  gen,          \* gen[q]: the generation in q's root record
  pages,        \* pages[k]: the page drain k planned and has not applied, or {}
  migrations    \* how many migrations have happened

\* Every variable, for stuttering.
vars == <<present, mapped, matches, heads, reg, logs, filling, tree, member, pending, writes,
          gen, pages, migrations>>

\* The variables only the drains and migrations touch.
drainVars == <<gen, pages, migrations>>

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
  /\ logs \in [Queries -> Seq(Docs)]                        \* each log lists documents
  /\ filling \in [Queries -> BOOLEAN]                       \* backfill owed or not
  /\ tree \in [Queries -> [Docs -> 0..Out]]                 \* each entry's heads, or Out for none
  /\ member \in [Queries -> SUBSET Docs]                    \* the listed documents
  /\ writes \in 0..MaxWrites                                \* bounded
  /\ gen \in [Queries -> Nat]                               \* a counter per root record
  /\ migrations \in 0..MaxMigrations                       \* bounded

\* No document, no query, no write.
Init ==
  /\ present = [d \in Docs |-> FALSE]                       \* nothing created
  /\ mapped = [d \in Docs |-> FALSE]                        \* nothing mapped
  /\ matches = [d \in Docs |-> FALSE]                       \* nothing matches
  /\ heads = [d \in Docs |-> 0]                             \* no head yet
  /\ reg = {}                                               \* nothing registered
  /\ logs = [q \in Queries |-> <<>>]                        \* every log empty
  /\ filling = [q \in Queries |-> FALSE]                    \* no backfill owed
  /\ tree = [q \in Queries |-> [d \in Docs |-> Out]]        \* every tree empty
  /\ member = [q \in Queries |-> {}]                        \* every member index empty
  /\ pending = {}                                           \* no writer in flight
  /\ writes = 0                                             \* nothing written
  /\ gen = [q \in Queries |-> 0]                            \* every record at its first generation
  /\ pages = [k \in Drains |-> {}]                          \* no page planned
  /\ migrations = 0                                         \* nothing migrated

\* Whether `op` can apply to d as it is now.
Allowed(d, op) ==
  CASE op \in {"create_in", "create_out"} -> ~present[d] /\ ~mapped[d]   \* a new document
    [] op = "purge" -> mapped[d]                                         \* a stored one, live or deleted
    [] OTHER -> present[d]                                               \* a live one

\* A writer begins a write of d: it reads the registrations, in its own
\* transaction, and remembers what it saw.
Begin(d, op) ==
  /\ pending = {} /\ writes < MaxWrites                     \* one writer at a time, with writes left
  /\ Allowed(d, op)                                         \* the write makes sense
  /\ pending' = {[d |-> d, op |-> op, saw |-> reg]}         \* what it read
  /\ UNCHANGED <<present, mapped, matches, heads, reg, logs, filling, tree, member, writes>>
  /\ UNCHANGED drainVars

\* The document's state after `op`.
NewPresent(d, op) == IF op \in {"create_in", "create_out"} THEN TRUE
                     ELSE IF op \in {"delete", "purge"} THEN FALSE ELSE present[d]
NewMapped(d, op) == IF op \in {"create_in", "create_out"} THEN TRUE
                    ELSE IF op = "purge" THEN FALSE ELSE mapped[d]
NewMatches(d, op) == IF op \in {"create_in", "update_in"} THEN TRUE
                     ELSE IF op \in {"create_out", "update_out"} THEN FALSE ELSE matches[d]

\* Whether the write leaves notes: every write does, except, with the bug, a
\* merge that only moves the heads.
Notes(op) == NoteHeadsOnly \/ op /= "merge_heads"

\* The writer commits. With a validated read, a registration that committed
\* since it began makes it run again instead: it ends here, and a fresh Begin
\* reads the new registrations.
Commit == \E w \in pending :                               \* a writer in flight
  /\ IF ValidatedRegistration /\ w.saw /= reg
     THEN /\ pending' = {}                                  \* the attempt aborts and writes nothing
          /\ UNCHANGED <<present, mapped, matches, heads, logs, writes>>
     ELSE LET d == w.d
              op == w.op
          IN /\ present' = [present EXCEPT ![d] = NewPresent(d, op)]   \* the document changes
             /\ mapped' = [mapped EXCEPT ![d] = NewMapped(d, op)]      \* a purge drops the mapping
             /\ matches' = [matches EXCEPT ![d] = NewMatches(d, op)]   \* its value changes
             /\ heads' = [heads EXCEPT ![d] = writes + 1]              \* every write moves the heads
             /\ logs' = IF Notes(op)
                        THEN [q \in Queries |->
                                IF \E r \in w.saw : LogOf(r) = q
                                THEN Append(logs[q], d)                \* one note per log a query it saw reads
                                ELSE logs[q]]
                        ELSE logs                                      \* the bug: no note
             /\ writes' = writes + 1                                   \* one more write
             /\ pending' = {}                                          \* the writer is done
  /\ UNCHANGED <<reg, filling, tree, member>>
  /\ UNCHANGED drainVars

\* A user registers q: from now on writers note it, and its backfill is owed.
Register(q) ==
  /\ q \notin reg                                           \* not yet registered
  /\ reg' = reg \cup {q}                                    \* every writer reads it from now on
  /\ filling' = [filling EXCEPT ![q] = TRUE]                \* the backfill comes first
  /\ UNCHANGED <<present, mapped, matches, heads, logs, tree, member, pending, writes>>
  /\ UNCHANGED drainVars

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
\* document resolved now. The page keeps the record it planned against (the
\* generation and the tree) and how many log entries it read.
Plan(k, q) ==
  /\ pages[k] = {}                                          \* drain k is free
  /\ q \in reg                                              \* q is registered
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
  /\ UNCHANGED <<present, mapped, matches, heads, reg, logs, filling, tree, member, pending,
                 writes, gen, migrations>>

\* Whether the record still is what page p planned against: its generation
\* or, with the bug, only its tree's root, which an apply that changed
\* nothing leaves as it was.
Unmoved(p) == IF Generation THEN gen[p.q] = p.gen ELSE tree[p.q] = p.base

\* Drain k applies its page. When the record moved, the page is dropped and
\* planned again. Otherwise the tree and the member index change together,
\* the backfill is done or the log entries the page read are truncated, and
\* the generation moves, all in one commit.
Apply(k) == \E p \in pages[k] :                           \* the page drain k planned
  /\ pages' = [pages EXCEPT ![k] = {}]                      \* drain k is free again
  /\ IF Unmoved(p) /\ (p.fill => filling[p.q])
     THEN /\ tree' = [tree EXCEPT ![p.q] = p.vals]          \* the planned tree
          /\ member' = [member EXCEPT ![p.q] = {d \in Docs : p.vals[d] /= Out}]   \* listed as in it
          /\ filling' = IF p.fill THEN [filling EXCEPT ![p.q] = FALSE] ELSE filling   \* backfill done
          /\ logs' = IF p.fill THEN logs
                     ELSE [logs EXCEPT ![LogOf(p.q)] =
                            SubSeq(logs[LogOf(p.q)], p.read + 1, Len(logs[LogOf(p.q)]))]   \* the read entries truncated
          /\ gen' = [gen EXCEPT ![p.q] = gen[p.q] + 1]       \* every applied page moves it
     ELSE UNCHANGED <<tree, member, filling, logs, gen>>     \* the record moved: plan again
  /\ UNCHANGED <<present, mapped, matches, heads, reg, pending, writes, migrations>>

\* A migration changes whether live document d matches, and no write notes
\* it. It restarts every registered query's backfill, which moves the
\* generation.
Migrate(d) ==
  /\ migrations < MaxMigrations /\ present[d]              \* a live document, migrations left
  /\ matches' = [matches EXCEPT ![d] = ~matches[d]]         \* the migrated value matches or not
  /\ filling' = IF RestartOnMigrate
                THEN [q \in Queries |-> filling[q] \/ q \in reg]   \* every backfill owed again
                ELSE filling                                \* the bug: nothing restarts
  /\ gen' = IF RestartOnMigrate /\ RestartMovesGeneration
            THEN [q \in Queries |-> IF q \in reg THEN gen[q] + 1 ELSE gen[q]]   \* the records move
            ELSE gen                                        \* the bug: they stay
  /\ migrations' = migrations + 1                           \* one more migration
  /\ UNCHANGED <<present, mapped, heads, reg, logs, tree, member, pending, writes, pages>>

\* Any one step happens next.
Next ==
  \/ \E d \in Docs, op \in Ops : Begin(d, op)               \* a write begins
  \/ Commit                                                 \* or commits
  \/ \E q \in Queries : Register(q)                         \* a registration
  \/ \E k \in Drains, q \in Queries : Plan(k, q)              \* a drain plans a page
  \/ \E k \in Drains : Apply(k)                              \* or applies it
  \/ \E d \in Docs : Migrate(d)                              \* a migration

\* Start in Init and take any steps.
Spec == Init /\ [][Next]_vars

\* Every value stays in its range.
INV_TypeOK == TypeOK

\* Nothing is left to do: no writer in flight, no page planned, no backfill
\* owed, every log empty.
Quiet ==
  /\ pending = {}                                           \* no writer in flight
  /\ \A k \in Drains : pages[k] = {}                        \* no page planned
  /\ \A q \in reg : ~filling[q]                             \* every backfill done
  /\ \A q \in Queries : logs[q] = <<>>                      \* every note applied

\* Once nothing is left to do, every registered query's tree holds exactly the
\* live documents that match, at their current heads.
INV_TreeExact ==
  Quiet => \A q \in reg : \A d \in Docs : tree[q][d] = Desired(d)

\* The member index lists exactly the documents in the tree.
INV_MemberMatchesTree ==
  \A q \in Queries : member[q] = {d \in Docs : tree[q][d] /= Out}
====
