---- MODULE BackupRestoreResume ----
\* The story: a node restores a CAR block backup that is cut into independent
\* zstd frames. A frame holds blocks and records. Within a frame the restorer
\* stores the frame's blocks (a put, idempotent, which marks each block
\* unmerged), walks the blocks in order, then applies the frame's state
\* records. Walking a block is two steps, and only the first one is in an
\* engine transaction:
\*   - apply: the block's counter delta is written and an APPLIED key is
\*     claimed in the merge transaction, so a second pass finds the key and
\*     applies nothing; the transaction commits;
\*   - finalize: after the commit, the blockstore's merged mark is set by a
\*     callback that logs and returns if the write fails, so the mark can be
\*     missing while the delta is durable.
\*
\* Relationships are records, not blocks, and are restored by reconciling a
\* set, not by replaying edges. A backup holds the complete relationship set
\* as of its snapshot - an incremental's state records are not a change list -
\* so the archive is compared with the destination's own relationship set,
\* dest, which is modelled apart from the archive's records:
\*   - every relationship the backup holds (This) is installed;
\*   - every relationship its parent chain held that it does not (Parent \
\*     This) is removed, because the source revoked it since the parent;
\*   - a relationship no backup in the chain held - a local grant, L, made on
\*     the importing node itself - is never touched.
\* Installing one is a tuple put and removing one is a tuple delete; both are
\* idempotent (a tuple stored twice is stored once) and each is a step of its
\* own, so the crash can come between any two of them.
\*
\* The chain this model imports: the parent backup (a full one) held r1 and
\* r2, the source then revoked r2, and this incremental holds r1 alone. Its
\* parent's import already ran on this node, so dest starts as {r1, r2, L}:
\* what the parent installed, plus a grant the node made itself. The record
\* frame's reconciliation therefore installs nothing (r1 is in dest already)
\* and has exactly one relationship to remove (r2); the block frames hold no
\* records at all, so they reconcile nothing.
\*
\* Who acts: one restorer, the crash that kills it between any two of its steps
\* (at most MaxCrashes times), the markstore's write failing on its own - that
\* is not a crash: the callback logs the error and the run carries on - and a
\* user, who may grant r2 on the node again after the first import finishes.
\*
\* What happens: the restorer works on the frame its cursor is on, one block at
\* a time: it visits the next block (applying its delta unless the APPLIED key
\* is already there), then finalizes the block it just visited (or loses that
\* mark write and carries on), then moves to the next block; once a frame's
\* blocks are walked, it retries any mark of the frame that is still missing
\* (the retry only sets the mark, never re-applies the delta: the APPLIED key
\* is what guarantees that), reconciles the frame's relationships - installing
\* each one the backup holds that dest lacks, then removing each one the frame
\* must drop that dest still has - and then advances. A crash saves what
\* committed: the stored blocks, the blocks whose delta and APPLIED key
\* committed, the merged marks that were set, the relationships installed and
\* removed; the in-flight position (the block visited but not yet finalized)
\* is lost, and the cursor is not saved, so a re-run starts at frame one and
\* walks forward again.
\*
\* Where a re-run starts, it decides per frame, once, at the frame's first
\* block: a frame whose every effect is durable - every block finalized and
\* its relationships reconciled (everything it holds installed, everything it
\* must drop gone) - is skipped without being stored, walked or applied; a
\* frame with any effect left is walked from its first block (and a walk
\* re-visits blocks already finalized, which applies nothing because their
\* APPLIED key is there). The two are exclusive: a frame that is skipped is
\* never also walked, and a frame that is walked is never skipped.
\*
\* An import that already completed can be run again (a reimport). The node
\* recorded its backup's trailer CID when it finished, and importing a backup
\* the node has recorded is a no-op entirely: it starts nothing, changes
\* nothing, and leaves even a relationship the user re-granted locally after
\* the first import in place, though the archive does not hold it. At most one
\* reimport is modelled.
\*
\* What must never happen:
\*   1. a block's counter delta is applied twice - INV_ExactlyOnce. The
\*      APPLIED key is what prevents it: merge skips a block whose key is
\*      already claimed, so a block whose delta committed before a crash is
\*      applied once even though its merged mark never got set;
\*   2. a run that finished left an archived block unfinalized, or a
\*      relationship unreconciled - INV_Complete. A frame may be skipped only
\*      when its blocks are finalized and its relationships reconciled, never
\*      merely when its blocks are stored or its relationships installed: a
\*      grant the source revoked must be gone when the run reports success;
\*   3. a relationship no backup in the chain held is removed - INV_LocalKept.
\*      A local grant is not the import's to delete;
\*   4. a frame whose effects are all durable is walked again - INV_NoRewalk.
\*      Walking it would re-read and re-mark every one of its blocks, which is
\*      the work the skip exists to save;
\*   5. the reimport changes anything - INV_ReimportNoOp. It starts from a
\*      finished run whose backup the node recorded, so it has nothing to do,
\*      and re-removing a locally re-granted relationship would be a change;
\*   6. (liveness) the run stops making progress forever with work left, or a
\*      run that finishes later changes - PROP_Finishes.
\* What must happen: under weak fairness on the restore's own steps and on the
\* successful mark retry, and with a bounded number of crashes, the run
\* finishes with every block applied once and finalized, every relationship
\* reconciled, and a reimport, if one happens, finished and harmless -
\* PROP_Finishes.
\*
\* The things a run changes are the frame-entry (skip or walk) check, the
\* APPLIED guard, the mark retry, the record part of the skip check, the rule
\* that the entry may not walk a frame it should skip, the removal of a
\* revoked relationship, the removal part of the skip check, the limit that
\* keeps a removal to what the parent chain held, and the recorded-CID check
\* that makes a reimport a no-op. GREEN has all of them. Each RED cfg removes
\* exactly one:
\*   Red_SkipStored  a re-run skips a frame whose blocks are stored but not
\*     finalized (the skip check reads the blockstore for presence instead of
\*     the merged mark): the crash caught the frame before it walked a block,
\*     the re-run skips it, and the run finishes with those blocks never
\*     applied or finalized (INV_Complete).
\*   Red_NoMergeGuard  apply does not read the APPLIED key: the crash caught a
\*     frame after a block's delta committed and before its merged mark, the
\*     re-run walks the frame again, and that block's delta is applied a
\*     second time (INV_ExactlyOnce).
\*   Red_NoMarkRetry  a merged mark whose write failed is never retried: the
\*     delta is durable and the mark is not, and the only thing that can set
\*     it again is a later crash and re-run (which walks the frame only
\*     because it is not done), so once the crash bound is spent the
\*     restorer never leaves the frame and never finishes (PROP_Finishes).
\*   Red_SkipIgnoresRecords  the skip check looks at the frame's blocks only:
\*     the crash caught the record frame before its relationships were
\*     reconciled, the re-run skips the frame because it holds no blocks to
\*     finalize, and the run finishes with the revoked relationship still
\*     there (INV_Complete).
\*   Red_WalkFinishedFrame  the frame-entry decision can walk a frame whose
\*     effects are all durable instead of skipping it: the run applies and
\*     finalizes nothing new, but it walks a completed frame again
\*     (INV_NoRewalk).
\*   Red_InsertOnly  an import installs the relationships a backup holds and
\*     removes none, so the grant the source revoked between the parent and
\*     this backup stays on the restored node though the archive does not hold
\*     it: anyone the source revoked can still act (INV_Complete).
\*   Red_SkipBeforeRemoval  the skip check of the record frame asks only that
\*     the backup's own relationships are in dest, not that the ones it must
\*     drop are gone: the crash caught the frame before it removed r2, the
\*     re-run calls the frame done and skips it, and the run finishes with the
\*     revoked grant still there (INV_Complete).
\*   Red_RemoveLocal  the removal drops everything in dest the backup does not
\*     hold, instead of only what its parent chain held: the local grant L is
\*     deleted, so an identity the node granted itself loses access
\*     (INV_LocalKept).
\*   Red_ReimportReconciles  the reimport ignores the trailer CID the node
\*     recorded and reconciles again: the user re-granted r2 after the import,
\*     and the reimport deletes it though a recorded backup changes nothing
\*     (INV_ReimportNoOp).
\*
\* What is abstracted: a block is its counter delta (+1); apply is one
\* atomic step that writes the delta and claims the APPLIED key, because the
\* key and the CRDT write share the engine transaction, and finalize is a
\* separate step after it, because the merged mark is set after commit; the
\* in-flight position lost by a crash is one box, the block visited and not
\* yet finalized; storing marks a block unmerged and never clears a merged
\* mark (a put of a block already stored is a no-op); the counter is clipped
\* at MaxApplies, which any value above one already breaks; the mark write
\* failing is a step of its own, after which the run keeps going exactly as
\* the code's callback does; a relationship is one tuple and dest is the set
\* of tuples the destination holds, so an install or a removal that finds the
\* tuple already in the state it wants is a no-op; the user's re-grant is one
\* tuple added to dest after the first import; three frames - two of two
\* blocks, and one of no blocks and the relationship records; one reimport;
\* every re-run starts at frame one and walks each frame in order.
\*
\* Code it models:
\*   crates/database/db/src/merge/merge_handler/field_ops.rs
\*     apply_field_op_once, which reads the block's APPLIED key from the
\*     headstore, applies the delta only when the key is absent, and sets the
\*     key with the delta in the same transaction; and
\*     best_effort_finalize_linked_field_blocks, which calls
\*     mark_batch_as_merged after that transaction commits and, when the call
\*     fails, logs a warning and returns - the delta stays durable and the
\*     block stays unmerged;
\*   crates/database/db/src/merge/merge_handler/batch.rs
\*     process_block_in_txn and try_batch_merge, where the apply pushes a
\*     PendingFieldBlockFinalization that runs as a post-commit action, so a
\*     crash between commit and callback leaves the delta durable and the
\*     block unmerged;
\*   crates/engine/blockstore/src/traits.rs put, which stores a block and
\*     marks it unmerged, is_merged, the merged mark the skip check reads,
\*     mark_as_merged, which removes the unmerged marker, and
\*     mark_batch_as_merged, the call whose error the callback swallows;
\*   crates/engine/storage/src/stores/blockstore.rs write_blocks, where a put
\*     of a block already stored changes nothing and a merged mark of a
\*     missing block changes nothing;
\*   crates/engine/acp/src/zanzibar/acp/document_acp.rs add_relationship, the
\*     DocumentACP implementation on ZanzibarDocumentACP, which asks
\*     has_relationship first and answers Ok(false) for a tuple that is
\*     already there, so installing a relationship is idempotent; and
\*     delete_relationship, which checks the requestor's manage relation and
\*     removes the tuple, and is the revoke the reconciliation replays;
\*     crates/engine/acp/src/zanzibar/store/persistent.rs store_relationship,
\*     which writes the tuple under a key derived from the tuple itself, and
\*     delete_relationship, which deletes that key and its index entry only
\*     when the tuple exists, so removing a relationship is idempotent.
\* The restore of #4114 is crates/database/db/src/backup/car_import/restore.rs
\* Restore: it stores each block (Restore::flush), merges it through the
\* merge handler, and marks the heads it merged merged (Restore::span,
\* through the block store's mark_batch_as_merged). Run again, it reads
\* every block again and the APPLIED guard and the merged mark skip what
\* was done: its skip is per block, a finer grain than this model's
\* frame-entry check, so a frame the model skips is one whose every block the
\* code skips. A finished import records its trailer CID
\* (car_import/record.rs record), and a recorded backup is skipped whole
\* (car_import/record.rs imported), the reimport. Relationships are
\* installed, never removed (car_import/state.rs store_relationships): the
\* code restores full backups only and
\* refuses an incremental one, so the removal of what a parent held is #4116's.
\* The frames themselves are the compression cut of #4113, and the records are
\* the state records of defra.backup.car.format.records.
EXTENDS Naturals, Sequences

\* How the archive was cut into frames: two frames of two blocks each, and a
\* last frame that holds this backup's relationship records and no blocks.
Frames == << <<"b1", "b2">>, <<"b3", "b4">>, <<>> >>

\* The relationships this backup holds: r1. An incremental's state records are
\* the complete set as of its snapshot, not a change list, so this is every
\* relationship the covered documents have now.
This == {"r1"}

\* The relationships the backup's parent chain held: the full backup held r1
\* and r2, and the source revoked r2 before this incremental was written.
Parent == {"r1", "r2"}

\* A relationship granted on the importing node itself that no backup in the
\* chain holds. The import must leave it alone.
Local == {"L"}

\* The relationship the user grants again on the node after the first import:
\* r2, which that import removed because the chain no longer holds it.
Regranted == "r2"

\* Every relationship name the model talks about: the shape of dest and
\* granted, and the set the removal step is quantified over.
Relationships == This \cup Parent \cup Local

CONSTANTS
  MergeGuard,          \* whether apply reads the APPLIED key (the apply guard)
  MarkRetry,           \* whether a missing merged mark is retried (#4114)
  SkipStored,          \* whether the skip check reads stored blocks (the bug)
  SkipIgnoresRecords,  \* whether the skip check ignores the frame's records (the bug)
  WalkDone,            \* whether the entry may walk a frame already durable (the bug)
  Reconcile,           \* whether the import removes what its parent held (the guard; FALSE is insert-only)
  SkipNeedsRemoval,    \* whether the skip check asks that the removals are done (FALSE is the bug)
  KeepLocal,           \* whether a removal is limited to Parent \ This (FALSE removes local grants, the bug)
  RecordedCheck,       \* whether a recorded trailer CID makes a reimport a no-op (FALSE is the bug)
  MaxCrashes           \* how often the node may crash; a bound, so the run can finish

\* The counter is clipped here; a block applied more than once already breaks
\* INV_ExactlyOnce, so the clip never hides a violation.
MaxApplies == 2

\* How many times the import can be started: the first run and one reimport.
\* Bounding it keeps the property about a finite number of invocations.
MaxInvocations == 2

\* A bound that is a number, so the crash count has a shape.
ASSUME MaxCrashes \in Nat

\* The blocks of frame i, as a set (the frame itself is ordered for the walk).
FrameSet(i) == {Frames[i][j] : j \in 1..Len(Frames[i])}

\* The relationship records of frame i: the last frame holds this backup's
\* relationships, the block frames hold none.
FrameRecords(i) == IF i = Len(Frames) THEN This ELSE {}

\* The relationships an import must remove while it processes frame i: those
\* its parent chain held and this backup does not, in the last frame, the one
\* for relationship records. The frame is picked by its position, not by
\* whether it holds records: a backup whose documents have no relationship
\* left (This empty) must still remove every one its parent held. With
\* KeepLocal (the guard) that is Parent \ This; without it (the bug) the
\* removal drops everything dest has that this backup does not hold, the
\* local grant too.
FrameDrop(i) ==
  IF i # Len(Frames)
    THEN {}
    ELSE IF KeepLocal THEN Parent \ This ELSE Relationships \ This

\* Every block the archive holds: the two block frames' contents (the record
\* frame holds none, so it adds nothing).
Blocks == FrameSet(1) \cup FrameSet(2) \cup FrameSet(3)

\* Every record the archive holds: the relationships whose installation and
\* removal are effects of the run.
Records == This

\* No block waiting to be finalized: the in-flight position before any visit.
Nobody == "none"

\* Where the restorer is: the frame it works on (Len(Frames) + 1 once the run
\* finished), the index of the next block of that frame to visit, the block it
\* visited and has not yet finalized, whether this invocation started with
\* durable state from an earlier one, which invocation this is, the blocks
\* stored, the blocks whose delta and APPLIED key committed, the blocks whose
\* merged mark is set, the destination's relationship set, the relationships
\* the user granted since the first import, how many times each block's delta
\* was applied, whether a durable frame was walked, whether the second
\* invocation changed anything, and how often the node crashed.
VARIABLES
  pos,        \* the frame the restorer is on, Len(Frames) + 1 when finished
  at,         \* the index of the next block of that frame to visit
  pending,    \* the block visited and not yet finalized, or Nobody
  rerun,      \* this invocation started with durable state from an earlier one
  invocations,\* 1 for the first run, 2 for the one reimport
  stored,     \* the blocks in the blockstore, merged or not
  applied,    \* the blocks whose delta and APPLIED key committed
  finalized,  \* the blocks whose merged mark is set
  dest,       \* the relationships the destination holds
  granted,    \* the relationships the user granted on the node after the import
  count,      \* count[b]: how many times block b's counter delta was applied
  rewalked,   \* a frame whose effects were all durable was walked (the bug's mark)
  changed,    \* the second invocation made a durable change
  crashes     \* how often the node crashed so far

\* Every variable, for the clauses that keep them unchanged.
vars == <<pos, at, pending, rerun, invocations, stored, applied, finalized,
          dest, granted, count, rewalked, changed, crashes>>

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ pos \in 1..Len(Frames) + 1
  /\ at \in 1..3
  /\ pending \in Blocks \cup {Nobody}
  /\ pending = Nobody \/ pending \in applied  \* a visit always applied or found its key
  /\ rerun \in BOOLEAN
  /\ invocations \in 1..MaxInvocations
  /\ stored \subseteq Blocks
  /\ applied \subseteq stored
  /\ finalized \subseteq applied
  /\ dest \subseteq Relationships
  /\ granted \subseteq Relationships
  /\ count \in [Blocks -> 0..MaxApplies]
  /\ rewalked \in BOOLEAN
  /\ changed \in BOOLEAN
  /\ crashes \in 0..MaxCrashes

\* The frame's blocks all have their merged mark.
FrameMarksDone(i) == FrameSet(i) \subseteq finalized

\* The frame's relationship work is done: every relationship the backup holds
\* is in dest, and every relationship the frame must drop is gone. That is the
\* rule the requirements state - This \subseteq dest and (Parent \ This) \cap
\* dest empty - and it is what the import's own advance waits for. Without the
\* removal (the bug) there is nothing to wait for, so the restorer calls the
\* frame done with the revoked relationship still in dest.
FrameRecordsDone(i) ==
  /\ FrameRecords(i) \subseteq dest
  /\ (Reconcile => FrameDrop(i) \cap dest = {})

\* The frame's effects are all durable: every block finalized and its
\* relationships reconciled. This is what the restorer's own advance waits
\* for, and it is what a re-run's skip check asks, correctly.
FrameDone(i) == FrameMarksDone(i) /\ FrameRecordsDone(i)

\* The record part of a re-run's skip check: the frame's relationship work is
\* done. With SkipNeedsRemoval (the guard) the check asks the whole rule above,
\* removals included; without it (the bug) it asks only that the relationships
\* the frame holds are in dest, so the record frame looks done before the
\* relationship it must remove is gone.
SkipRecordsDone(i) ==
  IF SkipNeedsRemoval THEN FrameRecordsDone(i) ELSE FrameRecords(i) \subseteq dest

\* Whether a re-run may skip frame i: its effects are durable. With SkipStored
\* (the bug) the check asks the blockstore whether the blocks are there instead
\* of whether their merged mark is set, so a frame the crash caught before its
\* walk looks done; with SkipIgnoresRecords (the bug) the check leaves the
\* records out, so the record frame looks done before its relationships are
\* reconciled.
FrameSkippable(i) ==
  /\ FrameSet(i) \subseteq (IF SkipStored THEN stored ELSE finalized)
  /\ (SkipIgnoresRecords \/ SkipRecordsDone(i))

\* Whether visiting block b writes its counter delta: it does unless the
\* APPLIED key is already there and the guard reads it.
Applies(b) == ~(b \in applied /\ MergeGuard)

\* Whether a durable effect taken now belongs to the reimport: only the second
\* invocation can change what the first one finished with.
OnReimport == invocations = MaxInvocations

\* A fresh run of this backup on a node that already imported its parent: frame
\* one, its first block, nothing in flight, no block stored, no delta applied,
\* no mark set, the destination holding what the parent installed and the
\* node's own grant, the user having granted nothing since, a counter at zero,
\* no rewalk, no reimport change, one invocation, no crash.
Init ==
  /\ pos = 1
  /\ at = 1
  /\ pending = Nobody
  /\ rerun = FALSE
  /\ invocations = 1
  /\ stored = {}
  /\ applied = {}
  /\ finalized = {}
  /\ dest = Parent \cup Local
  /\ granted = {}
  /\ count = [b \in Blocks |-> 0]
  /\ rewalked = FALSE
  /\ changed = FALSE
  /\ crashes = 0

\* The restorer stores its frame's blocks. A block already stored is left as
\* it is (a put is idempotent, so a merged mark is never cleared). The frame
\* entry decides once: on a re-run a frame the skip would skip is not stored
\* either, unless WalkDone (the bug) walks it.
Store ==
  /\ pos <= Len(Frames)
  /\ \/ ~rerun                              \* a first run stores every frame
     \/ ~FrameSkippable(pos)                 \* the frame has work left
     \/ WalkDone                              \* the bug: walk a durable frame
  /\ stored' = stored \cup FrameSet(pos)
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, applied, finalized,
                 dest, granted, count, rewalked, changed, crashes>>

\* The restorer visits the next block of its frame: it applies the block's
\* counter delta and claims its APPLIED key, in one step, unless the key is
\* already claimed and the guard reads it. A block already applied is visited
\* all the same - it is left in flight so it can be finalized - and its delta
\* is left alone. Without the guard (the bug) the delta is applied again.
\* A visit may not start a frame the skip would skip: at a frame's first block
\* on a re-run, a frame whose effects are all durable is only ever skipped,
\* unless WalkDone (the bug) lets the walk start on it.
ApplyAt ==
  /\ pos <= Len(Frames)                      \* the run has a frame to work on
  /\ at <= Len(Frames[pos])                  \* and a block of it left to visit
  /\ pending = Nobody                        \* the last visit was finalized
  /\ \/ at > 1                               \* mid-frame: always a walk
     \/ ~rerun                               \* a first run walks every frame
     \/ ~FrameSkippable(pos)                 \* the frame has work left
     \/ WalkDone                              \* the bug: walk a durable frame
  /\ LET b == Frames[pos][at] IN
     /\ b \in stored                         \* the block was stored
     /\ IF Applies(b)
          THEN \* Write the delta and claim the key, one transaction.
               /\ count[b] < MaxApplies      \* the clip, not a bound on the model
               /\ count' = [count EXCEPT ![b] = @ + 1]
               /\ applied' = applied \cup {b}
          ELSE \* The APPLIED key is already claimed: apply nothing.
               UNCHANGED <<applied, count>>
     /\ pending' = b                         \* left for the finalize step
     /\ at' = at + 1
     \* A visit at a frame's first block of a frame whose effects are all
     \* durable is exactly the walk a skip should have replaced.
     /\ rewalked' = (rewalked \/ (at = 1 /\ FrameDone(pos)))
     \* An apply the reimport makes would change what the first run left.
     /\ changed' = (changed \/ (OnReimport /\ Applies(b)))
  /\ UNCHANGED <<pos, stored, finalized, dest, granted, rerun, invocations,
                 crashes>>

\* The transaction has committed: the restorer sets the visited block's merged
\* mark in the blockstore. This is the step a crash can come between.
FinalizeAt ==
  /\ pos <= Len(Frames)
  /\ pending # Nobody                        \* a visited block is waiting
  /\ finalized' = finalized \cup {pending}   \* its merged mark is set
  /\ pending' = Nobody
  \* A finalize the reimport makes would change what the first run left, even
  \* a second mark on a block it already marked: the reimport is meant to
  \* finalize nothing.
  /\ changed' = (changed \/ OnReimport)
  /\ UNCHANGED <<pos, at, stored, applied, dest, granted, rerun, invocations,
                 count, rewalked, crashes>>

\* The merged mark's write fails. This is not a crash: mark_batch_as_merged
\* returns an error, the callback logs it and returns, and the run goes on. The
\* block keeps its delta and its APPLIED key; only its mark is missing, so a
\* retry before the frame is left can set it.
FinalizeLost ==
  /\ pos <= Len(Frames)
  /\ pending # Nobody                        \* a visited block was waiting
  /\ pending' = Nobody                       \* the write failed; the run moves on
  /\ UNCHANGED <<pos, at, finalized, stored, applied, dest, granted, rerun,
                 invocations, count, rewalked, changed, crashes>>

\* Before leaving a frame, the restorer re-reads the frame's merged marks and
\* retries one that is missing. The retry only sets the mark: it never applies
\* the delta again, because the block's APPLIED key is what made it durable in
\* the first place. Without the retry (the bug) nothing ever sets the mark.
RetryMarks(b) ==
  /\ MarkRetry
  /\ pos <= Len(Frames)
  /\ pending = Nobody                        \* nothing is in flight
  /\ at > Len(Frames[pos])                   \* the frame's blocks were walked
  /\ b \in FrameSet(pos) \ finalized         \* this block's mark is missing
  /\ b \in applied                           \* its delta committed, so no re-apply
  /\ finalized' = finalized \cup {b}         \* only the mark is set
  /\ changed' = (changed \/ OnReimport)      \* a mark set on the reimport is a change
  /\ UNCHANGED <<pos, at, pending, stored, applied, dest, granted, rerun,
                 invocations, count, rewalked, crashes>>

\* The frame's relationships are reconciled once its blocks are walked: every
\* relationship the backup holds that dest lacks is installed. A relationship
\* is a tuple: installing one that is already there changes nothing, which is
\* why this step is only needed for a tuple that is missing.
InstallRecord(r) ==
  /\ pos <= Len(Frames)
  /\ pending = Nobody                        \* the last visit was finalized
  /\ at > Len(Frames[pos])                   \* the frame's blocks were walked
  /\ r \in FrameRecords(pos)                 \* a record of this frame
  /\ r \notin dest                           \* whose tuple is not there yet
  /\ dest' = dest \cup {r}                   \* the install is a set insert
  /\ changed' = (changed \/ OnReimport)      \* an install on the reimport is a change
  /\ UNCHANGED <<pos, at, pending, stored, applied, finalized, granted, rerun,
                 invocations, count, rewalked, crashes>>

\* The frame's relationships are reconciled once its blocks are walked: every
\* relationship this frame must drop - one its parent chain held and the
\* backup does not, revoked at the source since the parent - is removed from
\* dest. Without Reconcile (the bug) nothing ever removes one; with KeepLocal
\* false (the bug) the candidates are everything dest holds that the backup
\* does not, so the removal reaches a local grant. A relationship is a tuple:
\* removing one that is already gone changes nothing, which is why this step
\* is only needed for a tuple that is there.
RemoveRevoked(r) ==
  /\ Reconcile                               \* the removal is implemented
  /\ pos <= Len(Frames)
  /\ pending = Nobody                        \* the last visit was finalized
  /\ at > Len(Frames[pos])                   \* the frame's blocks were walked
  /\ r \in FrameDrop(pos)                    \* a relationship this frame must drop
  /\ r \in dest                              \* which the destination still holds
  /\ dest' = dest \ {r}                      \* the removal is a set delete
  /\ changed' = (changed \/ OnReimport)      \* a removal on the reimport is a change
  /\ UNCHANGED <<pos, at, pending, stored, applied, finalized, granted, rerun,
                 invocations, count, rewalked, crashes>>

\* On a re-run, a frame whose effects are all durable is skipped: it is not
\* stored, walked or finalized, and the cursor moves to the next frame. With
\* SkipStored, SkipIgnoresRecords or SkipNeedsRemoval (the bugs) the check can
\* call a frame done that still has work, and the skip loses that work.
SkipFrame ==
  /\ pos <= Len(Frames)
  /\ rerun                                   \* only a re-run skips
  /\ at = 1                                  \* at the frame's entry, once
  /\ pending = Nobody                        \* nothing is in flight
  /\ FrameSkippable(pos)                     \* every effect is durable
  /\ pos' = pos + 1                          \* the whole frame is skipped
  /\ at' = 1
  /\ UNCHANGED <<pending, stored, applied, finalized, dest, granted, count,
                 rewalked, changed, rerun, invocations, crashes>>

\* The restorer moves on once it has walked its whole frame, finalized its last
\* block, retried every missing mark, and reconciled its relationships.
Advance ==
  /\ pos <= Len(Frames)
  /\ at > Len(Frames[pos])                   \* every block of the frame was visited
  /\ pending = Nobody                        \* and the last one finalized
  /\ FrameDone(pos)                          \* no missing mark, no unreconciled relationship
  /\ pos' = pos + 1
  /\ at' = 1
  /\ UNCHANGED <<pending, stored, applied, finalized, dest, granted, count,
                 rewalked, changed, rerun, invocations, crashes>>

\* The node crashes. The re-run starts at frame one; what committed - the
\* stored blocks, the applied blocks with their deltas and keys, the finalized
\* blocks with their marks, the relationships installed and removed, the
\* counts and the crash count - stays. The visited block that had not been
\* finalized is lost, so the re-run visits it again.
Crash ==
  /\ pos <= Len(Frames)                     \* a finished run has nothing to crash in
  /\ crashes < MaxCrashes                   \* bounded, so the run can finish
  /\ crashes' = crashes + 1
  /\ rerun' = TRUE                          \* the next attempt starts on durable state
  /\ pos' = 1
  /\ at' = 1
  /\ pending' = Nobody                      \* in-flight work is lost
  /\ UNCHANGED <<stored, applied, finalized, dest, granted, count, rewalked,
                 changed, invocations>>

\* The user grants r2 on the restored node again, after the first import
\* finished and before the reimport: the source had revoked it, so the import
\* removed it, and the node's user may grant it afresh. It is the node's own
\* grant, not the import's change, so it does not set changed.
UserRegrant ==
  /\ pos = Len(Frames) + 1                  \* the first import finished
  /\ invocations = 1                        \* and was never run again
  /\ Regranted \notin dest                  \* the import removed it
  /\ dest' = dest \cup {Regranted}          \* the user's grant is a set insert
  /\ granted' = granted \cup {Regranted}    \* remembered as the node's, not the archive's
  /\ UNCHANGED <<pos, at, pending, rerun, invocations, stored, applied,
                 finalized, count, rewalked, changed, crashes>>

\* The import is run again after it completed. The node recorded its backup's
\* trailer CID, so with RecordedCheck nothing starts and nothing changes: no
\* frame is stored, walked, skipped or reconciled, and the re-granted r2 stays.
\* Without the check (the bug) it starts over at frame one on the durable
\* state the first run left and reconciles again - which finds r2 in dest, no
\* longer held by the chain, and removes it. Only one reimport is modelled.
Reimport ==
  /\ pos = Len(Frames) + 1                  \* the first invocation finished
  /\ invocations = 1                        \* and was never run again
  /\ invocations' = 2
  /\ IF RecordedCheck
       THEN \* The recorded trailer CID makes this a no-op: nothing starts.
            UNCHANGED <<pos, at, pending, rerun>>
       ELSE \* The bug: a re-run from frame one on the durable state.
            /\ pos' = 1
            /\ at' = 1
            /\ pending' = Nobody
            /\ rerun' = TRUE
  /\ UNCHANGED <<stored, applied, finalized, dest, granted, count, rewalked,
                 changed, crashes>>

\* Nothing is left to do: the run finished.
Done ==
  /\ pos = Len(Frames) + 1
  /\ UNCHANGED vars

\* One step at a time: store, visit a block, finalize it or lose its mark,
\* retry a missing mark, install or remove a relationship, skip a durable
\* frame, advance, crash, grant a relationship again, or run the import again.
Spec == Init /\ [][Store \/ ApplyAt \/ FinalizeAt \/ FinalizeLost
                 \/ (\E b \in Blocks : RetryMarks(b))
                 \/ (\E r \in Records : InstallRecord(r))
                 \/ (\E r \in Relationships : RemoveRevoked(r))
                 \/ SkipFrame \/ Advance \/ Crash \/ UserRegrant
                 \/ Reimport \/ Done]_vars

\* Liveness adds what is promised: the restore's own steps - storing a frame,
\* visiting and finalizing its blocks, retrying a mark whose write failed,
\* installing and removing a frame's relationships, skipping a frame already
\* done, advancing - are taken whenever they can be. A mark write failing is
\* not promised away; what is promised is that the successful retry is taken
\* whenever a mark is missing, which is the assumption that mark writes
\* eventually succeed. The reimport is promised too: a completed import is run
\* again. The user's re-grant is not promised - it may happen or not - and
\* crashes are promised nothing beyond their bound.
SpecLive ==
  /\ Spec
  /\ WF_vars(Store)                         \* a frame's blocks are stored
  /\ WF_vars(ApplyAt)                       \* each block is visited
  /\ WF_vars(FinalizeAt)                    \* and finalized
  /\ WF_vars(SkipFrame)                     \* a done frame is skipped
  /\ WF_vars(Advance)                       \* and the run moves on
  /\ \A b \in Blocks : WF_vars(RetryMarks(b))     \* a missing mark is set, per block
  /\ \A r \in Records : WF_vars(InstallRecord(r)) \* a missing tuple is installed
  /\ \A r \in Relationships : WF_vars(RemoveRevoked(r)) \* a revoked tuple is removed
  /\ WF_vars(Reimport)                      \* a completed import is run again

\* No counter delta was applied twice at any time, and every block marked
\* applied or finalized had its delta applied exactly once; a finished run
\* applied every delta exactly once.
INV_ExactlyOnce ==
  /\ \A b \in Blocks : count[b] <= 1
  /\ \A b \in Blocks : b \in applied => count[b] = 1
  /\ \A b \in Blocks : b \in finalized => count[b] = 1
  /\ pos = Len(Frames) + 1 => \A b \in Blocks : count[b] = 1

\* A run that finishes leaves every archived block finalized and the
\* destination's relationships reconciled: the backup's own relationship (r1)
\* is there, the one its parent chain held and it revoked (r2) is gone, and
\* the local grant (L) survives. The only relationship it may have left that
\* it should have removed is one the user granted again after it finished,
\* which is the user's and not the archive's.
INV_Complete ==
  pos = Len(Frames) + 1 =>
    /\ Blocks \subseteq finalized
    /\ This \subseteq dest
    /\ (Parent \ This) \cap dest \subseteq granted
    /\ Local \subseteq dest

\* A relationship no backup in the chain held is never removed: the local
\* grant L is in the destination in every state, the first one included.
INV_LocalKept == Local \subseteq dest

\* No visit ever fell on a frame whose effects were already all durable: a
\* frame that is skipped is never walked as well.
INV_NoRewalk == ~rewalked

\* The reimport changes nothing: it starts from a finished run whose backup
\* the node recorded, so no counter is applied, no block finalized and no
\* relationship installed or removed while it runs - r2 re-granted locally in
\* between included, which stays because the backup is recorded.
INV_ReimportNoOp == ~changed

\* The run finishes: every frame is walked or skipped to the end, every block
\* is applied once and finalized, every relationship is reconciled, and no
\* reimport changed anything.
Finished ==
  /\ pos = Len(Frames) + 1
  /\ Blocks \subseteq finalized
  /\ This \subseteq dest
  /\ (Parent \ This) \cap dest \subseteq granted
  /\ Local \subseteq dest
  /\ \A b \in Blocks : count[b] = 1
  /\ ~changed

\* The import eventually finishes with every block applied and finalized,
\* every relationship reconciled, and a reimport, if one happened, harmless:
\* after some point, the run is finished and stays so. That needs the promise
\* above: a merged mark whose write failed is retried until it succeeds.
PROP_Finishes == <>[](Finished)

====
