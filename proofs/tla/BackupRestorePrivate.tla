---- MODULE BackupRestorePrivate ----
\* The story, in plain words.
\*
\* A node administrator restores a block backup into a node whose document
\* access control is local. On such a node a document of a collection with a
\* policy that nobody registered an owner for is public: anyone may read it.
\* A backup file holds every document's blocks first and its relationships
\* (each document's owner, and its grants) last, so an import commits each
\* document it creates long before that document's owner arrives.
\*
\* Who acts: the import, which goes through the file in order, document by
\* document, then the relationships in batches, then records the backup; the
\* uploader, who may stop the upload at any point and send the file again
\* later; a stranger, an identity the backup grants nothing, who may query
\* the node at any moment; and a client of the node, who may purge once a
\* document the node holds, just before the import merges it.
\*
\* The file holds five documents, in this order:
\*   - "first": its owner relationship is in the first batch of
\*     relationships;
\*   - "late": its owner relationship is in the second batch, at the 65th
\*     relationship or later, where the file may also carry a forged
\*     relationship that refuses the whole batch;
\*   - "held": the node holds it with its owner before this import starts,
\*     and its owner relationship is in the first batch;
\*   - "open": no relationship names it, so it is public in the backup;
\*   - "chained": a document an earlier file of the same chain created and
\*     the node recorded, public there and public in this file too; the node
\*     holds it before this import starts.
\*
\* The fix: before the import commits a document it creates, it writes, in
\* an earlier transaction, a mark that the document awaits its owner. Local
\* document access control reads that mark: a document that has no owner and
\* carries it is readable by nobody, and no collection policy opens it. The
\* marks stay until every relationship of the file is stored; only then does
\* the import take them away, page by page, and record the backup. A stopped
\* upload or a refused batch leaves them where they are, and the same caller's
\* next run of the file, which finds those documents created already, marks
\* nothing again and takes them away once its relationships are stored.
\*
\* A purge takes a document away with its owner and its mark. If it lands
\* after the import looked for the document and before the import merges it,
\* that merge creates the document again, so the merge writes the mark in its
\* own transaction when it finds the document gone.
\*
\* What must never happen:
\*   1. the stranger reads a document the backup does not make public, at any
\*      point during the import or after it ends, however it ends
\*      (INV_NeverWider);
\*   2. once the backup is recorded, a document the backup makes public is
\*      still closed (INV_OpenOnFinish);
\*   3. a document an earlier file of the chain left public is closed while
\*      this file is imported (INV_ChainedStaysOpen);
\*   4. the backup is recorded without every owner it holds (INV_OwnersLand);
\*   5. a refused run leaves an owned document readable
\*      (INV_RefusedStaysClosed).
\* And the import always ends, recorded or refused, once the uploader stops
\* stopping it (PROP_Ends); without a forged relationship the same caller's
\* run ends recorded (PROP_Finishes).
\*
\* Not modelled, argued in the code instead: a `@branchable` collection the
\* import creates carries the same mark from the write that activates it
\* (state.rs activate_unserved), so it behaves as one more created object;
\* a document whose genesis the node had not merged is marked whichever
\* caller's run claimed it, since that run may never commit it; the release
\* takes every run's marks of the file, whoever ran it, which for the one
\* caller here is the same set, and another caller's run stores every
\* relationship only if none names what an earlier run created, so what it
\* opens is public in the backup; two runs of the file at once, and where a
\* run decides whether a document awaits its owner (in the write that
\* records it, from the merges committed by then), are modelled in
\* BackupRestorePrivateRuns.tla; each file's mark on an object is its own
\* (one key per holder), so one file's release never opens what another
\* still holds; a purge forgets the marks of each document it removes
\* (collection/acp.rs release_purged_doc_objects), and a release keeps the
\* mark of a document whose owner the file holds and the node does not,
\* purged after this run stored that owner and created again by another
\* run, then leaves the file unrecorded for that run's caller to finish
\* (awaited.rs release, Restore::end); an export writes each mark left as
\* an `awaited` record naming its file, and an import of that export keeps
\* what it creates closed under that file until the file's own import lands
\* the owner, which BackupRestoreCarriedLock.tla models.
\*
\* Code it models:
\*   crates/database/db/src/backup/car_import/restore/batch.rs Restore::heads
\*     and Restore::stage_created stage the awaited mark of a document the
\*     import creates whose genesis the node had not merged;
\*     Restore::merge_runs writes the staged marks before any head merges
\*   crates/database/db/src/backup/car_import/restore.rs Restore::created
\*     which documents are fresh; Restore::flush writes the marks;
\*     Restore::end releases the marks only after the relationships, then
\*     records; Restore::stopped and Restore::abort release nothing
\*   crates/database/db/src/backup/car_import/held.rs ImportMerges::begin
\*     and created_since  a merge that finds its document purged writes the
\*     mark in the merge's own transaction
\*   crates/database/db/src/backup/car_import/awaited.rs write  the marks
\*     and their index; release  the pages that take this file's marks away
\*   crates/database/db/src/backup/car_import/state.rs store_relationships
\*     one batch of relationships in one transaction, refused whole on a
\*     forged one
\*   crates/engine/acp/src/zanzibar/acp/document_acp.rs check_doc_access,
\*     document_registration, is_doc_unregistered  a document with no owner
\*     and an awaited mark is closed
\*   crates/engine/acp/src/zanzibar/store/transaction.rs
\*     TransactionZanzibarStore::awaits_owner, await_owner, release_owner

EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS
  Mark,          \* "before": the awaited mark commits before the document; "after": just after it; "never": not at all
  Honoured,      \* TRUE when local document access control reads the awaited mark
  ReleaseLate,   \* TRUE when the marks are taken away only once every relationship batch is stored
  Release,       \* TRUE when the import takes the marks away before it records the backup
  ReleaseOnStop, \* TRUE in a RED: a stopped or refused run takes the marks away as it ends
  CloseInMerge,  \* TRUE when a merge that finds its document purged marks it in the same transaction
  FreshOnly,     \* TRUE when only a document whose genesis the node had not merged is marked
  Forged,        \* TRUE when the second batch of relationships carries a forged relationship
  MaxRuns        \* how many times the uploader sends the file at most

ASSUME Mark \in {"before", "after", "never"}
ASSUME Honoured \in BOOLEAN
ASSUME ReleaseLate \in BOOLEAN
ASSUME Release \in BOOLEAN
ASSUME ReleaseOnStop \in BOOLEAN
ASSUME CloseInMerge \in BOOLEAN
ASSUME FreshOnly \in BOOLEAN
ASSUME Forged \in BOOLEAN
ASSUME MaxRuns \in Nat \ {0}

\* The file's documents, in file order: the place of each in the file.
Order == <<"first", "late", "held", "open", "chained">>

\* Every document the file holds.
Docs == {"first", "late", "held", "open", "chained"}

\* The documents whose owner the file holds: anyone the backup grants nothing
\* may never read them.
Owned == {"first", "late", "held"}

\* The documents the backup makes public: no relationship names them.
PublicInBackup == {"open", "chained"}

\* The owners each relationship batch stores: the first batch holds the first
\* 64 relationships, the second the rest.
BatchOwners(b) == IF b = 1 THEN {"first", "held"} ELSE {"late"}

\* How many relationship batches the file holds.
Batches == 2

VARIABLES
  exists,   \* the documents the node holds committed
  owner,    \* the documents whose owner relationship the node holds
  awaited,  \* the documents carrying the awaited mark
  phase,    \* where the current run is: "docs", "rels", "release", "done", "stopped" or "refused"
  cursor,   \* in "docs", the place in the file of the document the run is on
  step,     \* in "docs", what the run does next to that document: "mark", "merge" or "markafter"
  batch,    \* in "rels", the next relationship batch
  runs,     \* how many times the uploader has sent the file
  recorded, \* TRUE once the backup is recorded
  purged    \* TRUE once a client purged a document: it does so once at most

vars == <<exists, owner, awaited, phase, cursor, step, batch, runs, recorded, purged>>

\* Every variable holds a value of the expected kind.
TypeOK ==
  /\ exists \subseteq Docs
  /\ owner \subseteq Docs
  /\ awaited \subseteq Docs
  /\ phase \in {"docs", "rels", "release", "done", "stopped", "refused"}
  /\ cursor \in 1..Len(Order)
  /\ step \in {"mark", "merge", "markafter"}
  /\ batch \in 1..Batches
  /\ runs \in 1..MaxRuns
  /\ recorded \in BOOLEAN
  /\ purged \in BOOLEAN

\* What a stranger reads: a document the node holds, with no owner (an owner
\* grants the stranger nothing here), and no awaited mark that local access
\* control reads. Such a document is public on a local-DAC node.
Readable(d) ==
  /\ d \in exists
  /\ d \notin owner
  /\ (d \notin awaited \/ ~Honoured)

\* The document the run is on in "docs".
Current == Order[cursor]

\* Whether the run marks `d`: a document the import creates, and, with the
\* fresh-only guard, only one whose genesis the node had not merged. "held"
\* is on the node already, and "chained" is one the chain created, which the
\* import also counts as its own.
Marks(d) == ~FreshOnly \/ d \notin exists

\* The node before the import: the chain's earlier file left "chained"
\* committed, recorded and public, and "held" is a document of the node's
\* own, with its owner.
Init ==
  /\ exists = {"chained", "held"}
  /\ owner = {"held"}
  /\ awaited = {}
  /\ phase = "docs"
  /\ cursor = 1
  /\ step = "mark"
  /\ batch = 1
  /\ runs = 1
  /\ recorded = FALSE
  /\ purged = FALSE

\* Moves the run past the current document: to the next one, or, after the
\* last, to the relationships.
NextDoc ==
  IF cursor = Len(Order)
  THEN /\ phase' = "rels"
       /\ cursor' = cursor
       /\ batch' = 1
  ELSE /\ phase' = phase
       /\ cursor' = cursor + 1
       /\ batch' = batch

\* The import's flush writes the awaited mark of the current document in its
\* own transaction, before the document's merge (Restore::merge_runs then
\* Restore::flush). Without the "before" guard this step writes nothing.
MarkDoc ==
  /\ phase = "docs"
  /\ step = "mark"
  /\ awaited' = IF Mark = "before" /\ Marks(Current)
                THEN awaited \cup {Current}
                ELSE awaited
  /\ step' = "merge"
  /\ UNCHANGED <<exists, owner, phase, cursor, batch, runs, recorded, purged>>

\* The document's merge commits: the node holds it. A document the node
\* holds already is merged again and changes nothing. One a purge took away
\* since the import looked is created again, and the merge writes its mark in
\* the same transaction (ImportMerges::created_since); a RED leaves that out.
\* In the "after" RED the mark is written in a step of its own right after
\* this commit.
MergeDoc ==
  /\ phase = "docs"
  /\ step = "merge"
  /\ exists' = exists \cup {Current}
  /\ IF Mark = "after" /\ Marks(Current)
     THEN /\ step' = "markafter"
          /\ UNCHANGED <<phase, cursor, batch>>
     ELSE /\ step' = "mark"
          /\ NextDoc
  /\ awaited' = IF CloseInMerge /\ purged /\ Current \notin exists
                THEN awaited \cup {Current}
                ELSE awaited
  /\ UNCHANGED <<owner, runs, recorded, purged>>

\* A client purges the document the import is about to merge, after the
\* import decided whether to mark it: the node forgets the document, its
\* owner and its mark. "chained" is left out: purged, it is a document this
\* import creates again and closes until it ends, which is what "open" shows.
Purge ==
  /\ phase = "docs"
  /\ step = "merge"
  /\ ~purged
  /\ Current \in exists
  /\ Current # "chained"
  /\ purged' = TRUE
  /\ exists' = exists \ {Current}
  /\ owner' = owner \ {Current}
  /\ awaited' = awaited \ {Current}
  /\ UNCHANGED <<phase, cursor, step, batch, runs, recorded>>

\* The "after" RED's late mark, written once the document is committed.
MarkAfterDoc ==
  /\ phase = "docs"
  /\ step = "markafter"
  /\ awaited' = awaited \cup {Current}
  /\ step' = "mark"
  /\ NextDoc
  /\ UNCHANGED <<exists, owner, runs, recorded, purged>>

\* One relationship batch in one transaction (state::store_relationships):
\* its owners are stored together, or, when it carries the forged
\* relationship, none of them is and the run is refused. After the last
\* batch the run goes on to take the marks away.
StoreBatch ==
  /\ phase = "rels"
  /\ IF batch = 2 /\ Forged
     THEN /\ phase' = "refused"
          /\ owner' = owner
          /\ awaited' = IF ReleaseOnStop THEN {} ELSE awaited
          /\ batch' = batch
     ELSE /\ owner' = owner \cup BatchOwners(batch)
          /\ awaited' = awaited
          /\ IF batch = Batches
             THEN /\ phase' = "release"
                  /\ batch' = batch
             ELSE /\ phase' = phase
                  /\ batch' = batch + 1
  /\ UNCHANGED <<exists, cursor, step, runs, recorded, purged>>

\* Where the import may take a mark away: only once every batch is stored,
\* or, in the early-release RED, already while the batches are stored.
ReleasePhases == IF ReleaseLate THEN {"release"} ELSE {"rels", "release"}

\* One page of the release (awaited::release) takes a mark of this file
\* away, in its own transaction.
ReleaseOne ==
  /\ Release
  /\ phase \in ReleasePhases
  /\ \E d \in awaited:
       awaited' = awaited \ {d}
  /\ UNCHANGED <<exists, owner, phase, cursor, step, batch, runs, recorded, purged>>

\* The import records the backup once no mark of it is left (or, in the
\* no-release RED, without taking any away).
Record ==
  /\ phase = "release"
  /\ (awaited = {} \/ ~Release)
  /\ recorded' = TRUE
  /\ phase' = "done"
  /\ UNCHANGED <<exists, owner, awaited, cursor, step, batch, runs, purged>>

\* The uploader stops the upload at any point of a run, as long as it will
\* send the file again. A stopped run settles what it merged and releases
\* nothing; in the RED it takes the marks away as it ends.
Stop ==
  /\ phase \in {"docs", "rels", "release"}
  /\ runs < MaxRuns
  /\ phase' = "stopped"
  /\ awaited' = IF ReleaseOnStop THEN {} ELSE awaited
  /\ UNCHANGED <<exists, owner, cursor, step, batch, runs, recorded, purged>>

\* The same caller sends the file again, from its start, after a stop or a
\* refusal.
Replay ==
  /\ phase \in {"stopped", "refused"}
  /\ runs < MaxRuns
  /\ runs' = runs + 1
  /\ phase' = "docs"
  /\ cursor' = 1
  /\ step' = "mark"
  /\ batch' = 1
  /\ UNCHANGED <<exists, owner, awaited, recorded, purged>>

\* Once recorded, or refused with no run left, nothing happens.
Done ==
  /\ (phase = "done" \/ (phase = "refused" /\ runs = MaxRuns))
  /\ UNCHANGED vars

\* The import's own steps.
ImportStep == MarkDoc \/ MergeDoc \/ MarkAfterDoc \/ StoreBatch \/ ReleaseOne \/ Record

Next == ImportStep \/ Purge \/ Stop \/ Replay \/ Done

\* The import keeps going while it can, and a caller whose upload stopped or
\* was refused sends the file again while it may; stopping is the uploader's
\* choice and never forced.
Spec == Init /\ [][Next]_vars /\ WF_vars(ImportStep) /\ WF_vars(Replay)

\* The stranger never reads a document the backup does not make public.
INV_NeverWider == \A d \in Docs : Readable(d) => d \in PublicInBackup

\* Once the backup is recorded, every document it makes public is public.
INV_OpenOnFinish == recorded => \A d \in PublicInBackup : Readable(d)

\* A document an earlier file of the chain left public stays public while
\* this file is imported.
INV_ChainedStaysOpen == Readable("chained")

\* A recorded backup's owners are all on the node.
INV_OwnersLand == recorded => Owned \subseteq owner

\* A refused run leaves closed every owned document it created: the batch
\* the forged relationship refuses stores none of its owners, and its marks
\* stay. Stated for the refused state alone, so a RED reaches the refusal.
INV_RefusedStaysClosed ==
  phase = "refused" => \A d \in Owned : ~Readable(d)

\* The import ends: recorded, or refused with no run left.
PROP_Ends == <>(phase = "done" \/ (phase = "refused" /\ runs = MaxRuns))

\* Without a forged relationship, the caller's runs end with the backup
\* recorded.
PROP_Finishes == ~Forged => <>recorded

====
