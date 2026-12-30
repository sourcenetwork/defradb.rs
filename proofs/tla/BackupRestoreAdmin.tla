---- MODULE BackupRestoreAdmin ----
\* The story, in plain words.
\*
\* A node administrator restores a block backup into a node that already
\* holds documents. Restoring is a node administration operation: node
\* access control, the `backup-import` permission, decides it, and every
\* write transaction of the import checks it again, so an admin who takes
\* the permission away while the import runs stops it at its next write.
\* Document access control decides who reads and writes documents through
\* queries; it never decides what an admin restores.
\*
\* Who acts: the import, which merges the backup's blocks one at a time,
\* then works through the backup's relationships in one transaction, then
\* records the backup as imported; the node's admin, who may take
\* `backup-import` away from the caller once, and may revoke the node's own
\* owner relationship on a document once, both while the import runs; and,
\* once the import is recorded, a later incremental of the same chain whose
\* file holds none of these relationships, as when every one was revoked on
\* the source: its revocation pass removes what this import added.
\*
\* The node holds two documents before the import: one with an owner
\* registered in its document access control, and one with no registration
\* at all. The backup changes both, and also creates a third document. A
\* fourth was purged from a `@branchable` collection: the collection's
\* history keeps its blocks merged, but no document of the node owns them,
\* so the node does not hold it and the backup creates it again. A fifth,
\* the late document, the node holds when the import reads its record, and
\* may purge while the import merges blocks. Purged before any block of it
\* merged, the next merge creates it again, and whether the node still holds
\* it is decided in the merge's own transaction. Purged after one merged, the
\* next merge would bring back a document without that block, so it stops the
\* import, and the backup imported again restores the whole document. The
\* unregistered document is one an earlier, stopped import merged without
\* marking its blocks merged: the node holds it all the same. Each document's changes in the backup are signed by its
\* owner and by a stranger, an identity with no relationship on this node.
\*
\* The backup's relationships name the owned document twice (its owner, as
\* the node holds it, and the stranger as a writer, which the node does not
\* hold), the unregistered document once (the stranger), the created, the
\* purged and the late documents once each (their owner), and a recreated
\* document: one an earlier file of the chain created, whose owner and
\* reader relationships that import
\* added and recorded, purged since and added again on the node under the
\* same owner, the reader granted again on the node, so no created mark
\* names it and both its relationships are the node's own. The file holds
\* its owner and not its reader, revoked on the source since. The chain's
\* earlier file also created a chained document and added a reader on it,
\* which the file no longer holds either. The file may also carry a forged
\* relationship: the stranger on a document another caller's import
\* created.
\*
\* What a relationship comes to:
\*   - on a document this caller's import (this file's or an earlier one of
\*     its chain) created: stored, and recorded as one the import added;
\*   - on a document another caller's import created: forged, and the import
\*     is refused with `backup relationship names document <docID>, which
\*     this import did not create`, before that transaction writes anything;
\*     the merged blocks stay and the import is not recorded;
\*   - on a document the node held: never written. One the node holds as it
\*     stands is accepted, read in that same transaction, so a revocation
\*     that commits first makes the transaction run again; any other is
\*     skipped, and the import's result reports it. Neither is recorded as
\*     one the import added.
\* What the chain's earlier imports recorded and the file no longer holds is
\* removed as the import is recorded, but only while its document still
\* carries this caller's created mark, read in that transaction: the chained
\* document's reader goes, the recreated document's reader stays.
\*
\* What must never happen:
\*   1. the import ends for any reason but node access control or a forged
\*      relationship (INV_OnlyNacOrForgeryStops): no block is rejected for
\*      its signer, whether its document was held or created, and no
\*      relationship on a held document refuses the import;
\*   2. the import gets to its relationships, or is recorded, without every
\*      block of the backup merged (INV_HeldLikeCreated);
\*   3. a block merges or a relationship is written after `backup-import`
\*      was taken away (INV_NacOnly), or the import is recorded then
\*      (INV_RecordNacOnly);
\*   4. the import, or a later incremental's revocation pass, takes away a
\*      block or a relationship the node held before (INV_AddOnly), other
\*      than the one the admin revoked;
\*   5. the import adds a relationship on anything but what this caller's
\*      imports created (INV_GrantsOnlyOnCreated);
\*   6. a relationship is reported accepted although the node no longer held
\*      it when its transaction committed (INV_NoStaleAccept);
\*   7. a skipped relationship goes unreported (INV_Reported);
\*   8. the import records as added a relationship it did not add
\*      (INV_RecordsOnlyAdded);
\*   9. a relationship the chain added on what it created and the file no
\*      longer holds outlives the import's record (INV_RevokesChain);
\*  10. a document the backup creates, the purged one and the late one
\*      purged before its merge among them, is recorded without its owner
\*      (INV_CreatedOwned);
\*  11. the import revokes a relationship its file holds, whatever it made
\*      of it (INV_FileHeldStays);
\*  12. a merge after a purge brings back a document without a block the
\*      import merged before that purge (INV_WholeDocument);
\*  13. a document the node held gains a relationship
\*      (INV_HeldTakesNoGrant).
\* And the import always ends (PROP_Ends).
\*
\* Code it models:
\*   crates/database/db/src/backup/car_import/restore.rs Restore::created
\*     a document is held when a document of the node owns its genesis
\*     (record.rs owned), whether or not that block is marked merged
\*   crates/database/db/src/backup/car_import/held.rs ImportMerges::begin
\*     each merge of a document held when its record arrived reads its
\*     genesis's owners again, by a validated scan, and marks it created
\*     for this caller in that transaction when a purge left it none, or
\*     stops the import when the import had merged a head of it
\*   crates/database/db/src/backup/car_import/restore.rs Restore::new  the
\*     one merge handler every document and collection of the import merges
\*     through, with no document access control hook, built with
\*     `with_import` so each merge transaction checks `backup-import`
\*     again; Restore::merge_head, merge, applied  a merge that is not
\*     merged or already held stops the import;
\*     Restore::flush_relationships  merges every pending head first, then
\*     sorts the relationships by what the store made of them;
\*     Restore::revoked  the file's whole set, stored, accepted and skipped,
\*     against the chain's recorded one; Restore::end  the report
\*   crates/database/db/src/backup/car_import/restore/batch.rs
\*     Restore::merge_run, Restore::merge_one, Restore::merge_deferred_one;
\*     Restore::heads  a document whose genesis another caller's import
\*     marked is that caller's, though its DocID carries no mark yet
\*   crates/database/db/src/backup/car_import/state.rs store_relationships,
\*     mark  the created-mark decision, the read for update of a held
\*     relationship (validated at commit though the transaction writes
\*     nothing), and the `backup-import` check of that transaction
\*   crates/database/db/src/merge/merge_handler/dispatch.rs run_attempt,
\*     batch.rs run_attempt  the import's part inside the merge transaction
\*   crates/database/db/src/backup/car_import/record.rs record  the
\*     transaction that records the import and applies its revocations,
\*     each only while its object reads `Mark::Ours`, and checks
\*     `backup-import` again too
\*   crates/database/db/src/backup/access.rs allowed_in  the check itself

EXTENDS FiniteSets

CONSTANTS
  DocCheck,        \* TRUE in a RED: a block of a document the node held is judged by document access control, as a peer's change is
  WriteRecheck,    \* TRUE when each merge and relationship transaction checks `backup-import` again
  RecordRecheck,   \* TRUE when the transaction that records the import checks `backup-import` again
  Drain,           \* TRUE when every pending head merges before the relationships are read
  MarkCheck,       \* TRUE when a relationship is stored only on what this caller's imports created
  Validated,       \* TRUE when the read that accepts a held relationship takes part in the commit's validation
  HeldToRecord,    \* TRUE in a RED: accepted and skipped relationships are recorded as ones the import added
  RevokeMarkCheck, \* TRUE when a revocation removes a relationship only while its object reads this caller's created mark
  HeldByOwner,     \* TRUE when a document is held only if a document of the node owns its merged genesis, not by the merged mark alone
  HeldInMerge,     \* TRUE when each merge of a document held at its record decides again, in its transaction, whether the node still holds it
  CutStops,        \* TRUE when a merge of a document purged after the import merged a block of it stops the import
  HeldUnsettled,   \* TRUE when a document whose merge committed is held though its blocks are not marked merged
  CountUnrecorded, \* TRUE when the file's accepted and skipped relationships count as its own against the chain's recorded set
  Report           \* TRUE when skipped relationships go into the import's result

ASSUME DocCheck \in BOOLEAN
ASSUME WriteRecheck \in BOOLEAN
ASSUME RecordRecheck \in BOOLEAN
ASSUME Drain \in BOOLEAN
ASSUME MarkCheck \in BOOLEAN
ASSUME Validated \in BOOLEAN
ASSUME HeldToRecord \in BOOLEAN
ASSUME RevokeMarkCheck \in BOOLEAN
ASSUME HeldByOwner \in BOOLEAN
ASSUME HeldInMerge \in BOOLEAN
ASSUME CutStops \in BOOLEAN
ASSUME HeldUnsettled \in BOOLEAN
ASSUME CountUnrecorded \in BOOLEAN
ASSUME Report \in BOOLEAN

\* The documents whose blocks the backup holds: one the node held under a
\* registered owner, one it held with no registration, one the backup
\* creates, one the node purged whose blocks it keeps merged, and the late
\* one the node holds and may purge while the import runs.
Docs == {"owned", "unregistered", "created", "purged", "late"}

\* The documents the node held before the import.
Held == {"owned", "unregistered", "late"}

\* The documents the node's document access control holds a registration
\* for when the import starts.
Registered == {"owned"}

\* Who signed a change: the document's owner, or a stranger with no
\* relationship on this node.
Signers == {"owner", "stranger"}

\* The backup's blocks: each document changed by each signer.
Backup == Docs \X Signers

\* The node's own blocks before the import: each held document's history.
Local == {<<d, "local">> : d \in Held}

\* Whether document access control lets signer `s` change document `d` on
\* this node: only its owner may.
MayChange(s, d) == s = "owner"

\* The check a peer's change gets, which the RED plants on the import: a
\* block of a held, registered document whose signer may not change it is
\* rejected. GREEN never makes it.
Judged(b) == DocCheck /\ b[1] \in Held /\ b[1] \in Registered /\ ~MayChange(b[2], b[1])

\* What a relationship may be on: what another caller's import created;
\* what this caller's imports created and what no import created (the
\* node's own, a recreated document among them) are defined below, as the
\* late document is this import's creation once a merge of it marked it.
Theirs == {"theirs"}

\* The owner relationship the admin may revoke while the import runs.
OwnerRel == <<"owned", "owner">>

\* The node's own relationships when the import starts.
NodeRels == {OwnerRel, <<"recreated", "owner">>, <<"recreated", "reader">>}

\* The reader the chain's earlier import added on the document it created,
\* revoked on the source since.
ChainedRel == <<"chained", "reader">>

\* What the chain's earlier imports recorded as added: the recreated
\* document's owner and reader, from before its purge, and the chained
\* document's reader.
ChainRecorded == {<<"recreated", "owner">>, <<"recreated", "reader">>, ChainedRel}

\* The forged relationship a file may carry.
Forged == <<"theirs", "stranger">>

\* The backup's relationships, with the forged one when the file carries it.
Rels(f) ==
  {OwnerRel, <<"owned", "stranger">>, <<"unregistered", "stranger">>,
   <<"created", "owner">>, <<"purged", "owner">>, <<"recreated", "owner">>,
   <<"late", "owner">>}
  \cup (IF f THEN {Forged} ELSE {})

\* Where the import is: merging blocks; in its relationship transaction;
\* done with its relationships; recorded; stopped by node access control;
\* stopped because a block was rejected; refused for a forged relationship.
States == {"running", "relating", "related", "recorded", "stopped", "rejected", "refused"}

\* Where an import ends.
Ends == {"recorded", "stopped", "rejected", "refused"}

VARIABLES
  merged,        \* the blocks the node holds merged
  todo,          \* the backup's blocks the import has not merged yet
  allowed,       \* whether the caller still holds `backup-import`
  revoked,       \* whether the admin took `backup-import` away during the import
  state,         \* where the import is, one of States
  illicit,       \* whether a block merged or a relationship was written after `backup-import` was taken away
  illicitRecord, \* whether the import was recorded after `backup-import` was taken away
  forged,        \* whether the file carries the forged relationship
  grants,        \* the relationships the node's document access control holds
  dropped,       \* the node's own relationships the admin revoked
  read,          \* whether the relationship transaction has made its reads
  stored,        \* the relationships it stores
  accepted,      \* the relationships it accepts as the node holds them
  skipped,       \* the relationships it skips
  recordedSet,   \* the relationships the import records as added
  revocations,   \* what the recording transaction removes
  reported,      \* the skipped relationships the import's result names
  stale,         \* whether a relationship was accepted that the node no longer held at commit
  childDone,     \* whether the later incremental's revocation pass ran
  purged,        \* whether the node purged the late document while the import ran
  lateMarked,    \* whether a merge of the late document marked it created for this caller
  cut,           \* the late document's blocks the import had merged when the node purged it
  broken         \* whether a merge brought the late document back without those blocks

\* All the variables, for stuttering steps.
vars == <<merged, todo, allowed, revoked, state, illicit, illicitRecord, forged,
          grants, dropped, read, stored, accepted, skipped, recordedSet,
          revocations, reported, stale, childDone, purged, lateMarked, cut, broken>>

\* What this caller's imports created (this file's document and the
\* chain's, the purged one unless a RED takes its merged genesis for a
\* document the node holds, the late one once a merge of it marked it, and
\* the unregistered one when a RED takes its unmarked blocks for a document
\* the node does not hold), and what no import created.
Ours == {"created", "chained"} \cup (IF HeldByOwner THEN {"purged"} ELSE {})
          \cup (IF lateMarked THEN {"late"} ELSE {})
          \cup (IF HeldUnsettled THEN {} ELSE {"unregistered"})
Unmarked == {"owned", "recreated"}
              \cup (IF HeldUnsettled THEN {"unregistered"} ELSE {})
              \cup (IF HeldByOwner THEN {} ELSE {"purged"})
              \cup (IF lateMarked THEN {} ELSE {"late"})

\* Every relationship any variable may hold.
AllRels == Rels(TRUE) \cup NodeRels \cup {ChainedRel}

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ merged \subseteq (Backup \cup Local)
  /\ todo \subseteq Backup
  /\ allowed \in BOOLEAN
  /\ revoked \in BOOLEAN
  /\ state \in States
  /\ illicit \in BOOLEAN
  /\ illicitRecord \in BOOLEAN
  /\ forged \in BOOLEAN
  /\ grants \subseteq AllRels
  /\ dropped \subseteq NodeRels
  /\ read \in BOOLEAN
  /\ stored \subseteq AllRels
  /\ accepted \subseteq AllRels
  /\ skipped \subseteq AllRels
  /\ recordedSet \subseteq AllRels
  /\ revocations \subseteq AllRels
  /\ reported \subseteq AllRels
  /\ stale \in BOOLEAN
  /\ childDone \in BOOLEAN
  /\ purged \in BOOLEAN
  /\ lateMarked \in BOOLEAN
  /\ cut \subseteq Backup
  /\ broken \in BOOLEAN

\* The import has passed its first check (BackupAccess models that one): the
\* node holds its own blocks and relationships and the one the chain's
\* earlier import added, every block of the backup is
\* to merge, the caller holds `backup-import`, and the file carries the
\* forged relationship or not.
Init ==
  /\ merged = Local
  /\ todo = Backup
  /\ allowed = TRUE
  /\ revoked = FALSE
  /\ state = "running"
  /\ illicit = FALSE
  /\ illicitRecord = FALSE
  /\ forged \in BOOLEAN
  /\ grants = NodeRels \cup {ChainedRel}
  /\ dropped = {}
  /\ read = FALSE
  /\ stored = {}
  /\ accepted = {}
  /\ skipped = {}
  /\ recordedSet = {}
  /\ revocations = {}
  /\ reported = {}
  /\ stale = FALSE
  /\ childDone = FALSE
  /\ purged = FALSE
  /\ lateMarked = FALSE
  /\ cut = {}
  /\ broken = FALSE

\* The relationship stage's own variables, untouched by a step outside it.
relVars == <<read, stored, accepted, skipped, recordedSet, revocations, reported, stale>>

\* The import merges block `b` in a transaction of its own. The transaction
\* first checks `backup-import` again (unless a RED leaves that out) and
\* stops the import when it is gone. Otherwise the block merges, whoever
\* signed it and whether or not the node held its document, unless a RED
\* judges it as a peer's change and rejects it. A merge of the late
\* document reads in its transaction whether the node still holds it:
\* purged, the merge creates it again and marks it created for this caller
\* (unless a RED keeps the decision its record's arrival made).
Merge(b) ==
  /\ state = "running"
  /\ b \in todo
  /\ IF WriteRecheck /\ ~allowed
       THEN /\ state' = "stopped"
            /\ UNCHANGED <<merged, todo, illicit, lateMarked, broken>>
       \* The purge took away a block of it the import had merged.
       ELSE IF CutStops /\ b[1] = "late" /\ cut # {}
       THEN /\ state' = "stopped"
            /\ UNCHANGED <<merged, todo, illicit, lateMarked, broken>>
       ELSE IF Judged(b)
       THEN /\ state' = "rejected"
            /\ UNCHANGED <<merged, todo, illicit, lateMarked, broken>>
       ELSE /\ merged' = merged \cup {b}
            /\ todo' = todo \ {b}
            \* A merge with the permission gone is what must never happen.
            /\ illicit' = (illicit \/ ~allowed)
            /\ lateMarked' = (lateMarked \/ (HeldInMerge /\ b[1] = "late" /\ purged))
            /\ broken' = (broken \/ (b[1] = "late" /\ cut # {}))
            /\ UNCHANGED state
  /\ UNCHANGED <<allowed, revoked, illicitRecord, forged, grants, dropped, childDone, purged, cut>>
  /\ UNCHANGED relVars

\* The relationship records are read: every pending head merges first,
\* unless a RED reads them with heads still pending.
StartRelating ==
  /\ state = "running"
  /\ todo = {} \/ ~Drain
  /\ state' = "relating"
  /\ UNCHANGED <<merged, todo, allowed, revoked, illicit, illicitRecord, forged,
                 grants, dropped, childDone, purged, lateMarked, cut, broken>>
  /\ UNCHANGED relVars

\* The relationship transaction's reads: each relationship's created marks,
\* and, for one on a document no import created, whether the node holds it
\* as it stands. A forged one refuses the import with nothing written.
ReadRels ==
  /\ state = "relating"
  /\ ~read
  /\ LET rels == Rels(forged) IN
     IF MarkCheck /\ forged
       THEN /\ state' = "refused"
            /\ UNCHANGED relVars
       ELSE /\ read' = TRUE
            /\ stored' = IF MarkCheck THEN {r \in rels : r[1] \in Ours} ELSE rels
            /\ accepted' = IF MarkCheck THEN {r \in rels : r[1] \in Unmarked /\ r \in grants} ELSE {}
            /\ skipped' = IF MarkCheck THEN {r \in rels : r[1] \in Unmarked /\ r \notin grants} ELSE {}
            /\ UNCHANGED <<state, recordedSet, revocations, reported, stale>>
  /\ UNCHANGED <<merged, todo, allowed, revoked, illicit, illicitRecord, forged,
                 grants, dropped, childDone, purged, lateMarked, cut, broken>>

\* The relationship transaction commits. It checks `backup-import` first.
\* A validated read of an accepted relationship that a revocation removed
\* since makes the transaction run again. Otherwise it stores what it
\* stores, records what the import added, works out the chain's
\* revocations against the file's whole set (what it stored, accepted and
\* skipped), and reports what it skipped.
CommitRels ==
  /\ state = "relating"
  /\ read
  /\ IF WriteRecheck /\ ~allowed
       THEN /\ state' = "stopped"
            /\ UNCHANGED <<grants, illicit, relVars>>
       ELSE IF Validated /\ \E r \in accepted : r \notin grants
       THEN /\ read' = FALSE
            /\ UNCHANGED <<state, grants, illicit, stored, accepted, skipped,
                           recordedSet, revocations, reported, stale>>
       ELSE /\ grants' = grants \cup stored
            /\ illicit' = (illicit \/ ~allowed)
            /\ stale' = \E r \in accepted : r \notin grants
            /\ recordedSet' = stored \cup (IF HeldToRecord THEN accepted \cup skipped ELSE {})
            /\ revocations' = ChainRecorded \ (stored \cup (IF CountUnrecorded THEN accepted \cup skipped ELSE {}))
            /\ reported' = IF Report THEN skipped ELSE {}
            /\ state' = "related"
            /\ UNCHANGED <<read, stored, accepted, skipped>>
  /\ UNCHANGED <<merged, todo, allowed, revoked, illicitRecord, forged, dropped, childDone, purged, lateMarked, cut, broken>>

\* Whether the recording transaction removes relationship `r`: only while
\* its object reads this caller's created mark, unless a RED removes it
\* blindly.
Revokes(r) == ~RevokeMarkCheck \/ r[1] \in Ours

\* The import records the backup and applies its revocations, in a
\* transaction that checks `backup-import` again too.
Record ==
  /\ state = "related"
  /\ IF RecordRecheck /\ ~allowed
       THEN /\ state' = "stopped"
            /\ UNCHANGED <<grants, illicitRecord>>
       ELSE /\ grants' = grants \ {r \in revocations : Revokes(r)}
            /\ illicitRecord' = ~allowed
            /\ state' = "recorded"
  /\ UNCHANGED <<merged, todo, allowed, revoked, illicit, forged, dropped, childDone, purged, lateMarked, cut, broken>>
  /\ UNCHANGED relVars

\* The admin takes `backup-import` away while the import runs, once.
Revoke ==
  /\ state \in {"running", "relating", "related"}
  /\ allowed
  /\ allowed' = FALSE
  /\ revoked' = TRUE
  /\ UNCHANGED <<merged, todo, state, illicit, illicitRecord, forged, grants, dropped, childDone, purged, lateMarked, cut, broken>>
  /\ UNCHANGED relVars

\* The admin revokes the node's own owner relationship while the import
\* runs, once: a transaction of its own that commits whenever it does.
DropOwner ==
  /\ state \in {"running", "relating", "related"}
  /\ dropped = {}
  /\ grants' = grants \ {OwnerRel}
  /\ dropped' = {OwnerRel}
  /\ UNCHANGED <<merged, todo, allowed, revoked, state, illicit, illicitRecord, forged, childDone, purged, lateMarked, cut, broken>>
  /\ UNCHANGED relVars

\* A later incremental of the chain, holding none of these relationships,
\* revokes every one the chain's imports recorded as added, by the same
\* rule.
Child ==
  /\ state = "recorded"
  /\ ~childDone
  /\ grants' = grants \ {r \in recordedSet : Revokes(r)}
  /\ childDone' = TRUE
  /\ UNCHANGED <<merged, todo, allowed, revoked, state, illicit, illicitRecord, forged, dropped, purged, lateMarked, cut, broken>>
  /\ UNCHANGED relVars

\* The node purges the late document while the import merges blocks, once,
\* after the import read its record: before, between or after the merges of
\* its blocks, and `cut` keeps those the import had merged. Its blocks
\* stay merged in its `@branchable` collection's history, and no document
\* of the node owns them any more.
Purge ==
  /\ state = "running"
  /\ ~purged
  /\ purged' = TRUE
  /\ cut' = {b \in Backup : b[1] = "late" /\ b \notin todo}
  /\ UNCHANGED <<merged, todo, allowed, revoked, state, illicit, illicitRecord, forged,
                 grants, dropped, childDone, lateMarked, broken>>
  /\ UNCHANGED relVars

\* The import takes its next step, or the admin acts, or the child runs.
Next ==
  \/ \E b \in Backup : Merge(b)
  \/ StartRelating \/ ReadRels \/ CommitRels \/ Record
  \/ Revoke \/ DropOwner \/ Child \/ Purge

\* The import keeps taking steps while it runs.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* The import ends only because node access control stopped it or the file
\* carries a forged relationship, or because a purge cut a document it was
\* merging: never because a block was rejected, and never stopped otherwise
\* while the caller still held `backup-import`.
INV_OnlyNacOrForgeryStops ==
  /\ state # "rejected"
  /\ state = "stopped" => (revoked \/ cut # {})
  /\ state = "refused" => forged

\* The import reaches its relationships, and so its record, only with every
\* block of the backup merged, for documents the node held exactly as for
\* the one it created.
INV_HeldLikeCreated ==
  state \in {"relating", "related", "recorded"} => Backup \subseteq merged

\* No block merged and no relationship was written after `backup-import`
\* was taken away.
INV_NacOnly == ~illicit

\* The import was not recorded after `backup-import` was taken away.
INV_RecordNacOnly == ~illicitRecord

\* Nothing the node held before is taken away, by the import or by a later
\* incremental's revocation pass: every block, and every relationship but
\* the one the admin revoked.
INV_AddOnly ==
  /\ Local \subseteq merged
  /\ (NodeRels \ dropped) \subseteq grants

\* Every relationship the node gained is on what this caller's imports
\* created.
INV_GrantsOnlyOnCreated == \A r \in grants \ NodeRels : r[1] \in Ours

\* No relationship was accepted that the node no longer held when its
\* transaction committed.
INV_NoStaleAccept == ~stale

\* Once the relationships are done, the result names every skipped one.
INV_Reported == state \in {"related", "recorded"} => reported = skipped

\* The import records as added only relationships on what this caller's
\* imports created.
INV_RecordsOnlyAdded == \A r \in recordedSet : r[1] \in Ours

\* Once the import is recorded, and before a later incremental revokes
\* anything, every document the backup creates has its owner: the late
\* document too once the node purged it before any merge of it.
INV_CreatedOwned ==
  (state = "recorded" /\ ~childDone) =>
    /\ {<<"created", "owner">>, <<"purged", "owner">>} \subseteq grants
    /\ (purged /\ cut = {}) => <<"late", "owner">> \in grants

\* Once the relationships are done, the import revokes none its file holds,
\* whether it stored, accepted or skipped it.
INV_FileHeldStays ==
  state \in {"related", "recorded"} => revocations \cap Rels(forged) = {}

\* No merge brought a purged document back without a block the import had
\* merged of it.
INV_WholeDocument == ~broken

\* No document the node held through the whole import gained a relationship,
\* the one whose blocks were never marked merged among them.
INV_HeldTakesNoGrant ==
  \A r \in grants \ NodeRels : r[1] \notin {"owned", "unregistered"}

\* Once the import is recorded, the chained document's reader, which the
\* file no longer holds, is gone.
INV_RevokesChain == state = "recorded" => ChainedRel \notin grants

\* The import always ends.
PROP_Ends == <>(state \in Ends)
====
