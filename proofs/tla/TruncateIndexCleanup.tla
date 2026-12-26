---- MODULE TruncateIndexCleanup ----
\* The story: a client truncates a collection that has secondary indexes. The
\* truncate deletes the documents in chunks, reads the index definitions and
\* clears their entries, then sweeps deferred work a page at a time. While
\* it runs, someone else can create a new index on the same collection: the
\* create commits the index into the collection's definition, then a backfill
\* writes an entry for each live document, a page at a time, and can fail
\* after some pages have committed, which leaves the index's build marked
\* failed with its entries still on disk.
\*
\* Who acts: the truncate (deleting the documents, then reading which indexes
\* to clean and committing the cleanup), the index creator, each new index's
\* backfill, and one deferred drain after the sweep.
\*
\* What must never happen:
\*   - an index entry outlives the truncate for a document the truncate
\*     deleted, whatever index it belongs to: one created during the truncate,
\*     or one whose build failed;
\*   - the cleanup deletes another collection's documents or index entries;
\*   - text postings, BM25 corpus statistics or vector epoch state outlive
\*     the metadata sweep;
\*   - deferred records and log rows for deleted documents outlive the sweep;
\*   - the sweep drops or renumbers pending work for a live document;
\*   - a drain crosses a gap when truncating, or mistakes a short page for a
\*     full one and claims progress when all its documents had to be skipped.
\*
\* How the code keeps it: the cleanup transaction reads the collection's
\* definition inside itself, after every chunk has committed, and cleans every
\* index it declares, a failed build's too. An index it does not see was
\* defined after that read, so after the chunks: its backfill can only find
\* documents that are still alive, because every backfill page reads each
\* document it indexes as a validated read, and a page that read a document a
\* chunk deleted before the page committed runs again without it. So no lock
\* between index creation and truncate is needed, and none is taken. The
\* cleanup deletes each declared index's own key prefix, never one prefix for
\* the whole collection, which for some short IDs is also the start of another
\* family's keys (proofs/lean/IndexPrefix.lean proves which prefixes overlap).
\* The full-text prefix clears postings and both forms of corpus statistics.
\* The vector clear removes the live graph and its metadata and trained state,
\* then drops the pending writes of that epoch without rewinding its log.
\* The deferred sweep checks whether each document is still present. A create
\* after metadata cleanup can still add work; the sweep leaves it where it
\* was appended and moves its cursor even when it removes nothing.
\* The metadata cleanup's own prefix deletes are one validated scan: a writer
\* that commits a key into a prefix after the sweep read past it makes the
\* cleanup's commit conflict, so it runs again and deletes the key, rather
\* than a fresh unvalidated page scan resuming past what landed behind it.
\* In the ordered index's log, deleting a victim's row between surviving
\* rows leaves a gap. A drain snapshots the first retained rows, then
\* truncates their contiguous runs only. It counts rows, not positions
\* spanned. A later write can still append between planning and applying.
\*
\* Code it models:
\*   crates/database/db/src/collection/ops/truncate/all.rs
\*     DB::truncate_all              the chunks, then the metadata cleanup
\*     DB::truncate_metadata_in      the cleanup: every version's definition
\*                                   read through
\*                                   get_collections_by_collection_id, then
\*                                   ordered and full-text prefixes of every
\*                                   declared ordered and full-text index
\*   crates/engine/storage/src/index/fulltext.rs
\*     FullTextIndex::prefix_for     covers postings and corpus statistics
\*   crates/database/db/src/index/vector/epoch_cleanup.rs
\*     begin, cleanup               retire and reclaim the old vector build;
\*                                  this model abstracts their completed effect.
\*                                  VectorEpochIdentity models their intermediate states.
\*   crates/database/db/src/index/vector/store/kv.rs
\*     KvNodeStore::remove_page      deletes bounded graph and pending-log pages
\*   crates/database/db/src/index/create.rs
\*     DB::stage_index_definition    the create's definition commit
\*   crates/database/db/src/index/backfill.rs
\*     BackfillPage::index           a page: validated reads of the definition
\*                                   and of each document it indexes
\*     DB::record_backfill_failure   a failed build, entries kept
\*   crates/database/db/src/collection/ops/truncate/deferred.rs
\*     DB::truncate_deferred_indexes, DeferredPage::run   the page loop
\*   crates/database/db/src/index/deferred/cleanup.rs
\*     remove_page, log_page         check liveness and seek past the last key
\*   crates/database/db/src/index/deferred/drain.rs
\*     plan, Plan::runs, Plan::only_renumbers, apply   read and trim a sparse page
EXTENDS FiniteSets, Naturals  \* sets of documents and indexes, and log positions

CONSTANTS
  Docs,          \* the documents the collection holds when the truncate starts
  OldIndexes,    \* the indexes it already has, built, when the truncate starts
  NewIndexes,    \* the indexes someone can create while the truncate runs
  Source,        \* where the cleanup learns the indexes (see ASSUME below)
  Which,         \* which of those indexes it cleans (see ASSUME below)
  BackfillRead,  \* how a backfill page reads a document (see ASSUME below)
  Boundary,      \* what key prefix the cleanup deletes (see ASSUME below)
  SweepCheck     \* whether the sweep's range is validated (see ASSUME below)

\* There are documents to truncate, an index to clean, and one to create.
ASSUME Docs # {} /\ OldIndexes # {} /\ NewIndexes # {}
\* An index is either old or new, never both.
ASSUME OldIndexes \cap NewIndexes = {}
\* "InTxn": the cleanup reads the definition in its own transaction, after
\*   the chunks (the fix);
\* "Captured": it uses the collection it was handed when the truncate began.
ASSUME Source \in {"InTxn", "Captured"}
\* "Declared": every index the definition names (the fix);
\* "Writable": only indexes whose build has not failed.
ASSUME Which \in {"Declared", "Writable"}
\* "Validated": a page reads each document it indexes, and a document deleted
\*   before the page commits makes the page run again;
\* "Snapshot": a page reads its documents and commits their entries even if
\*   they were deleted in between.
ASSUME BackfillRead \in {"Validated", "Snapshot"}
\* "Index": the cleanup deletes one prefix per index (the fix);
\* "Collection": it deletes the collection's whole prefix, which, for a short
\*   ID such as 100 (the byte `d`), is also the prefix of every collection's
\*   documents.
ASSUME Boundary \in {"Index", "Collection"}
\* "Validated": the cleanup's prefix scan validates its range, so a key a
\*   committer lands in a swept prefix before the cleanup commits makes the
\*   cleanup run again and delete it (the fix);
\* "Pages": each page is a fresh unvalidated scan that resumes after the last
\*   key it read, so a key landed behind it is never seen.
ASSUME SweepCheck \in {"Validated", "Pages"}

\* Every index the model knows.
Indexes == OldIndexes \cup NewIndexes

\* Another collection's document, the keys the cleanup must never touch.
Other == "other"

\* The snapshot of victims excludes these survivors. Their pending work is
\* interleaved with writes to one victim before its chunk purges it.
EarlyDocs == {"first", "second"}
Victim == CHOOSE d \in Docs : TRUE
EarlyRecords == {<<1, "first">>, <<2, "second">>}
OldRecord == <<3, Victim>>
EarlyWork == {<<1, "first">>, <<3, "second">>}
OldWork == {<<2, Victim>>, <<4, Victim>>}

\* A create and update after metadata cleanup can append another row; it
\* can even land after the drain has taken its snapshot.
Later == "later"
NewRecord == <<4, Later>>
NewWork == <<5, Later>>
LogPositions == 1..5
DrainCap == 3

\* The full-text corpus and the live vector epoch own different kinds of keys.
CorpusParts == {"postings", "legacy-stats", "stat-shards"}
EpochParts == {"graph", "metadata", "trained", "pending-rows"}

\* Each RED omission turns off one family sweep without touching the other.
ClearCorpus == TRUE
ClearEpoch == TRUE
\* A document that survives the purge keeps the vector build in place; the
\* RED override retires the build anyway.
KeepSurvivorEpoch == TRUE
OmitCleanup == FALSE

\* RED configs substitute one broken policy at a time.
SweepMode == "Selective"
DropSurvivor == "DropSurvivor"  \* delete live work too
LeaveStale == "LeaveStale"      \* retain even work for a deleted document
NoResume == "NoResume"          \* start every page at the first remaining row
StopOnNoRemoval == "StopOnNoRemoval"  \* stop if a full retained record page deleted nothing

DrainMode == "Exact"
DenseRuns == "DenseRuns"  \* truncate the span instead of the rows read
DenseCount == "DenseCount"  \* count the span instead of the rows read

VARIABLES
  live,         \* the truncated collection's documents still on disk
  deleted,      \* the documents the truncate deleted
  defined,      \* the indexes in the collection's definition
  failed,       \* the defined indexes whose build failed
  entries,      \* index entries on disk: <<index, document>> pairs
  lateEntry,    \* an entry a writer landed in a swept prefix during the sweep
  pending,      \* backfill pages read but not committed ("Snapshot" only)
  otherLive,    \* whether the other collection's document is still on disk
  tPc,          \* "chunks", "read", "commit", "records", "log", or "done"
  tSeen,        \* the indexes the cleanup's open transaction will clean
  deferred,     \* records, rows, sweep cursors, later create and drain state
  search        \* corpus state and vector epoch state, separate key families

vars == <<live, deleted, defined, failed, entries, lateEntry, pending, otherLive, tPc, tSeen, deferred, search>>

\* Every variable holds a value of the right shape.
TypeOK ==
  /\ live \subseteq Docs                                  \* live documents are the collection's
  /\ deleted \subseteq Docs                               \* so are the deleted ones
  /\ defined \subseteq Indexes                            \* only known indexes are defined
  /\ failed \subseteq defined                             \* only a defined index can fail
  /\ entries \subseteq Indexes \X Docs                    \* entries pair an index with a document
  /\ lateEntry \in BOOLEAN                                \* a late entry landed or not
  /\ pending \subseteq Indexes \X Docs                    \* pending pages are pairs too
  /\ otherLive \in BOOLEAN                                \* the other document is there or not
  /\ tPc \in {"chunks", "read", "commit", "records", "log", "done"}  \* a known step
  /\ tSeen \subseteq Indexes                              \* the cleanup cleans known indexes
  /\ deferred.records \subseteq EarlyRecords \cup {OldRecord, NewRecord}
  /\ deferred.recordAfter \in 0..4
  /\ deferred.rows \subseteq EarlyWork \cup OldWork \cup {NewWork}
  /\ deferred.after \in {0} \cup LogPositions
  /\ deferred.created \in BOOLEAN
  /\ deferred.plan \subseteq LogPositions
  /\ deferred.attempted \subseteq LogPositions
  /\ deferred.settled \subseteq LogPositions
  /\ deferred.applied \in BOOLEAN
  /\ deferred.skipped \in BOOLEAN
  /\ deferred.progressed \in BOOLEAN
  /\ search.corpus \subseteq CorpusParts                  \* the modeled full-text keys
  /\ search.epoch \subseteq EpochParts                     \* the modeled vector keys
  /\ search.survivor \in BOOLEAN                           \* a document survived the purge or not

\* The truncate is about to start: every document is live and has an entry in
\* every old index; no new index exists yet.
Init ==
  /\ live = Docs                         \* nothing deleted yet
  /\ deleted = {}                        \* so the truncate deleted nothing
  /\ defined = OldIndexes                \* only the old indexes
  /\ failed = {}                         \* their builds finished
  /\ entries = OldIndexes \X Docs        \* each old index holds every document
  /\ lateEntry = FALSE                   \* nothing landed during the sweep yet
  /\ pending = {}                        \* no backfill page is open
  /\ otherLive = TRUE                    \* the other collection's document is there
  /\ tPc = "chunks"                      \* the truncate starts with the documents
  /\ tSeen = {}                          \* no cleanup transaction yet
  /\ deferred = [records |-> EarlyRecords \cup {OldRecord}, recordAfter |-> 0,
                  rows |-> EarlyWork \cup OldWork, after |-> 0, created |-> FALSE,
                  plan |-> {}, attempted |-> {}, settled |-> {}, applied |-> FALSE,
                  skipped |-> FALSE, progressed |-> FALSE]
  \* Either a document survives the purge or none does; both are explored.
  /\ search \in {[corpus |-> CorpusParts, epoch |-> EpochParts, survivor |-> s] : s \in BOOLEAN}

\* ---------------------------------------------------------------- truncate

\* The chunks delete every document that existed when the truncate began.
\* Each chunk reads the documents it deletes, so a page indexing one of them
\* cannot commit across it: the chunks act as one step here.
Chunks ==
  /\ tPc = "chunks"                      \* the documents go first
  /\ deleted' = live                     \* the documents it found
  /\ live' = {}                          \* are gone
  /\ tPc' = "read"                       \* next the cleanup
  /\ UNCHANGED <<defined, failed, entries, lateEntry, pending, otherLive, tSeen, deferred, search>>

\* The indexes the cleanup would clean, out of a set of defined indexes and the
\* failed ones among them.
Cleaned(def, fail) == IF Which = "Declared" THEN def ELSE def \ fail

\* The cleanup opens its transaction and learns the indexes: from a read of the
\* definition, or from the collection the truncate was handed, which has the
\* old indexes, all built.
Read ==
  /\ tPc = "read"                                              \* the chunks are done
  /\ tSeen' = IF Source = "Captured"
                THEN Cleaned(OldIndexes, {})                   \* the handed collection
                ELSE Cleaned(defined, failed)                  \* the definition as it is now
  /\ tPc' = "commit"                                           \* next the commit
  /\ UNCHANGED <<live, deleted, defined, failed, entries, lateEntry, pending, otherLive, deferred, search>>

\* The keys of the indexes in `seen`, which an index-at-a-time cleanup deletes.
IndexKeys(seen) == {e \in entries : e[1] \in seen}

\* The cleanup commits and deletes its keys: each index it saw, or, with the
\* collection-wide prefix, every entry of the collection and, for a short ID
\* that spells `d`, the other collection's document too. (Its reads are
\* validated, so a definition change between read and commit would run it
\* again; the invariants hold without that, so the model leaves it out.)
\* What the commit leaves behind, whichever way it got here.
CommitEffect ==
  /\ entries' = IF Boundary = "Index"
                   THEN entries \ IndexKeys(tSeen)             \* one prefix per index
                   ELSE {}                                     \* the whole collection prefix
  /\ otherLive' = (otherLive /\ Boundary = "Index")            \* `/d/` swept with it
  \* The vector epoch is retired only when no document survived the purge
  \* (VectorEpochStartPage::run returns Surviving otherwise).
  /\ search' = [corpus |-> IF ClearCorpus THEN {} ELSE search.corpus,
                epoch |-> IF ClearEpoch /\ (~search.survivor \/ ~KeepSurvivorEpoch)
                            THEN {} ELSE search.epoch,
                survivor |-> search.survivor]
  /\ tPc' = "records"                                         \* deferred work goes last

Commit ==
  /\ tPc = "commit"                                            \* the read is done
  \* A validated sweep cannot commit across a key it did not read; a paged
  \* one neither sees the key nor conflicts on it, so it commits anyway.
  /\ SweepCheck = "Pages" \/ ~lateEntry                       \* no unread key left
  /\ lateEntry' = lateEntry                                    \* "Pages" keeps it on disk
  /\ CommitEffect
  /\ UNCHANGED <<live, deleted, defined, failed, pending, tSeen, deferred>>

\* A writer commits an index entry into a prefix the cleanup is sweeping,
\* after the sweep has read past that key and before the cleanup commits.
LateWrite ==
  /\ tPc = "commit"                                            \* the sweep is running
  /\ ~lateEntry                                                \* one such write is enough
  /\ lateEntry' = TRUE                                         \* it is on disk
  /\ UNCHANGED <<live, deleted, defined, failed, entries, pending, otherLive, tPc, tSeen, deferred, search>>

\* A validated sweep cannot commit over a key it did not read: its commit
\* conflicts, it reads the prefix again, and the rerun deletes the entry and
\* commits, so the entry never outlives the sweep. With "Pages" this step
\* cannot run, and `Commit` leaves the entry behind.
ValidateSweep ==
  /\ tPc = "commit" /\ lateEntry
  /\ SweepCheck = "Validated"
  /\ lateEntry' = FALSE                                        \* the rerun covers it
  /\ CommitEffect
  /\ UNCHANGED <<live, deleted, defined, failed, pending, tSeen, deferred>>

\* Liveness when a page checks a position record or an owed row.
Exists(d) == d \in live \cup EarlyDocs \/ (d = Later /\ deferred.created)

\* Normal cleanup keeps live work; the RED policies blindly keep or drop it all.
Keep(d) ==
  SweepMode = "LeaveStale" \/ (SweepMode # "DropSurvivor" /\ Exists(d))

\* A page holds at most one record. Read after the last visited key even when
\* nothing was deleted. A short page hands off to the log; the RED shortcut
\* mistakes a full page of surviving records for an exhausted scan.
UnreadRecords == {r \in deferred.records : r[1] > deferred.recordAfter}

SweepRecords ==
  /\ tPc = "records"                                         \* ordinary entries were cleared
  /\ IF UnreadRecords = {}
       THEN /\ tPc' = "log"                                 \* the record prefix is exhausted
            /\ UNCHANGED deferred
       ELSE LET row == CHOOSE r \in UnreadRecords : \A s \in UnreadRecords : r[1] <= s[1]
            IN /\ deferred' = [deferred EXCEPT !.recordAfter = row[1],
                    !.records = IF Keep(row[2]) THEN @ ELSE @ \ {row}]
               /\ tPc' = IF SweepMode = "StopOnNoRemoval" /\ Keep(row[2])
                            THEN "done" ELSE tPc            \* a full page always has a cursor
  /\ UNCHANGED <<live, deleted, defined, failed, entries, lateEntry, pending, otherLive, tSeen, search>>

\* A surviving create and update can commit before, during or after the sweep.
CreateSurvivor ==
  /\ tPc \in {"records", "log", "done"} /\ ~deferred.created
  /\ deferred' = [deferred EXCEPT !.records = @ \cup {NewRecord},
       !.rows = @ \cup {NewWork}, !.created = TRUE]
  /\ UNCHANGED <<live, deleted, defined, failed, entries, lateEntry, pending, otherLive, tPc, tSeen, search>>

\* One row per page suffices to expose a scan stuck on a retained row. The
\* seek starts strictly after the last visited key, not the last deleted key.
Unread == {r \in deferred.rows : SweepMode = "NoResume" \/ r[1] > deferred.after}

\* Remove the first row of the page only if its document is gone and remember
\* its key either way. An empty page ends the sweep.
SweepLog ==
  /\ tPc = "log"
  /\ IF Unread = {}
       THEN /\ tPc' = "done"
            /\ UNCHANGED deferred
       ELSE LET row == CHOOSE r \in Unread : \A s \in Unread : r[1] <= s[1]
            IN /\ deferred' = [deferred EXCEPT !.after = row[1],
                    !.rows = IF Keep(row[2]) THEN @ ELSE @ \ {row}]
               /\ UNCHANGED tPc
  /\ UNCHANGED <<live, deleted, defined, failed, entries, lateEntry, pending, otherLive, tSeen, search>>

\* ---------------------------------------------------------------- drain

Positions(rows) == {r[1] : r \in rows}

\* A snapshot takes up to the cap of the oldest rows that actually exist.
PlanDrain ==
  /\ tPc = "done" /\ deferred.plan = {} /\ deferred.rows # {}
  /\ LET positions == Positions(deferred.rows)
     IN deferred' = [deferred EXCEPT !.plan =
          {p \in positions : Cardinality({q \in positions : q < p}) < DrainCap}]
  /\ UNCHANGED <<live, deleted, defined, failed, entries, lateEntry, pending, otherLive, tPc, tSeen, search>>

\* A dense plan confuses the range between its end points with its rows.
Span(positions) ==
  {p \in LogPositions : (\E q \in positions : q <= p) /\ (\E q \in positions : p <= q)}

\* Exercise a successful apply and a short page whose documents are all
\* skipped. Each row names a different live document after the sweep; for a
\* full skipped page the ordinary DeferredIndex model covers carrying to tail.
ApplyDrain(skip) ==
  /\ deferred.plan # {} /\ ~deferred.applied
  /\ (skip => Cardinality(deferred.plan) < DrainCap)
  /\ LET planned == deferred.plan
         span == Span(planned)
         count == Cardinality(IF DrainMode = DenseCount THEN span ELSE planned)
         noOp == skip /\ Cardinality(planned) = count /\ count < DrainCap
         affected == IF noOp THEN {}
                     ELSE IF DrainMode = DenseRuns THEN span ELSE planned
     IN /\ deferred' = [deferred EXCEPT !.applied = TRUE, !.skipped = skip,
                   !.attempted = affected, !.progressed = ~noOp,
                   !.settled = IF skip THEN {} ELSE planned,
                   !.rows = IF skip THEN @ ELSE {r \in @ : r[1] \notin affected}]
  /\ UNCHANGED <<live, deleted, defined, failed, entries, lateEntry, pending, otherLive, tPc, tSeen, search>>

\* ---------------------------------------------------------------- index creator

\* Someone creates a new index: its definition commits, at any point of the
\* truncate, nothing holding it back.
Create(i) ==
  /\ i \in NewIndexes \ defined          \* not created yet
  /\ defined' = defined \cup {i}         \* now in the definition
  /\ UNCHANGED <<live, deleted, failed, entries, lateEntry, pending, otherLive, tPc, tSeen, deferred, search>>

\* ---------------------------------------------------------------- backfill

\* A new index whose build is still running.
Building(i) == i \in (defined \cap NewIndexes) \ failed

\* A validated page indexes a live document in one commit: a document deleted
\* between its read and its commit makes it run again and not find it.
PageValidated(i, d) ==
  /\ BackfillRead = "Validated"          \* the page reads are validated
  /\ Building(i)                         \* the build runs
  /\ d \in live                          \* the document is still there
  /\ <<i, d>> \notin entries             \* and not indexed yet
  /\ entries' = entries \cup {<<i, d>>}  \* its entry commits
  /\ UNCHANGED <<live, deleted, defined, failed, lateEntry, pending, otherLive, tPc, tSeen, deferred, search>>

\* An unvalidated page reads a live document ...
PageRead(i, d) ==
  /\ BackfillRead = "Snapshot"           \* the page reads are not validated
  /\ Building(i)                         \* the build runs
  /\ d \in live                          \* the document is there when read
  /\ <<i, d>> \notin entries \cup pending \* not indexed or being indexed
  /\ pending' = pending \cup {<<i, d>>}  \* the page holds it
  /\ UNCHANGED <<live, deleted, defined, failed, entries, lateEntry, otherLive, tPc, tSeen, deferred, search>>

\* ... and commits its entry later, whether the document is still there or not.
PageCommit(p) ==
  /\ p \in pending                       \* an open page
  /\ Building(p[1])                      \* whose build still runs
  /\ entries' = entries \cup {p}         \* its entry commits
  /\ pending' = pending \ {p}            \* the page is done
  /\ UNCHANGED <<live, deleted, defined, failed, lateEntry, otherLive, tPc, tSeen, deferred, search>>

\* A build fails after some pages committed: the index stays defined, marked
\* failed, with its entries on disk.
Fail(i) ==
  /\ Building(i)                          \* the build runs
  /\ \E d \in Docs : <<i, d>> \in entries \* and committed a page
  /\ failed' = failed \cup {i}            \* it is marked failed
  /\ pending' = {p \in pending : p[1] # i} \* its open pages are dropped
  /\ UNCHANGED <<live, deleted, defined, entries, lateEntry, otherLive, tPc, tSeen, deferred, search>>

\* ---------------------------------------------------------------- spec

\* One of the truncate's own steps.
TruncateStep == Chunks \/ Read \/ LateWrite \/ ValidateSweep \/ Commit \/ SweepRecords \/ SweepLog

\* Any actor's step.
Next ==
  \/ TruncateStep
  \/ CreateSurvivor
  \/ PlanDrain
  \/ \E skip \in BOOLEAN : ApplyDrain(skip)
  \/ \E i \in NewIndexes : Create(i) \/ Fail(i)
  \/ \E i \in NewIndexes, d \in Docs : PageValidated(i, d) \/ PageRead(i, d)
  \/ \E p \in pending : PageCommit(p)

\* The truncate keeps getting turns, so it finishes.
Spec == Init /\ [][Next]_vars /\ WF_vars(TruncateStep)

\* Once the truncate is done, no index entry names a document it deleted.
INV_NoEntryForTruncatedDoc ==
  tPc = "done" => \A e \in entries : e[2] \notin deleted

\* A key a writer landed inside a swept prefix does not outlive the sweep.
INV_NoLateEntryAfterSweep == tPc = "done" => ~lateEntry

\* The cleanup never deletes the other collection's document.
INV_OtherCollectionIntact == otherLive

\* Before deferred cleanup starts, the full-text corpus has no old data.
INV_EmptyCorpus ==
  tPc \in {"records", "log", "done"} => search.corpus = {}

\* At the same point, with no surviving document, the live vector epoch has
\* no old graph or pending rows.
INV_EmptyVectorEpoch ==
  tPc \in {"records", "log", "done"} /\ ~search.survivor => search.epoch = {}

\* A document that survived the purge still has its whole vector build.
INV_SurvivorVectorEpoch ==
  search.survivor => search.epoch = EpochParts

\* After the sweep, neither a position record nor a log row names a victim.
INV_NoDeferredWorkForTruncatedDoc ==
  tPc = "done" => /\ \A r \in deferred.records : r[2] \notin deleted
                  /\ \A r \in deferred.rows : r[2] \notin deleted

\* Keep the original log key until the drain settles the work. In particular,
\* a write that appended after the snapshot must still be pending.
INV_DeferredSurvivorIntact ==
  /\ EarlyRecords \subseteq deferred.records
  /\ (deferred.created => NewRecord \in deferred.records)
  /\ LET liveRows == IF deferred.created THEN EarlyWork \cup {NewWork} ELSE EarlyWork
     IN \A r \in liveRows : (r \in deferred.rows) <=> (r[1] \notin deferred.settled)

\* Count even delete attempts for absent positions: each costs a write.
INV_DrainOnlyPlanned ==
  deferred.applied /\ ~deferred.skipped => deferred.attempted = deferred.plan

\* A short all-skipped page does not claim progress or write to the log.
INV_ShortSkippedDrainIsNoOp ==
  deferred.applied /\ deferred.skipped =>
    ~deferred.progressed /\ deferred.attempted = {}

\* The truncate finishes, whatever the index creator and the backfills do.
LIVE_TruncateFinishes == <>(tPc = "done")
====
