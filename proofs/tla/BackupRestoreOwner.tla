------------------------- MODULE BackupRestoreOwner -------------------------
\* The story. A node imports a backup that holds one signed document of a
\* protected collection. The document's blocks come first in the file and its
\* relationships, its owner among them, come last. The document had an owner
\* where the backup was taken, or it had none and everyone could read it.
\* The import can be cut off at any point and run again. Meanwhile strangers
\* try to read the document and a peer sends a stranger's change to it.
\*
\* On this node a document with no owner is public, so merging one before its
\* owner is known would show it to everyone. The import therefore gives a new
\* document its genesis's signer as owner for the time being. The backup's own
\* owner replaces it when it comes. Once the whole file has checked out, a
\* document the backup gave no owner loses the signer again.
\*
\* What must never happen: a stranger reads a document that has an owner in the
\* backup; a finished import leaves a document with an owner it did not have,
\* or without the one it had; a stranger's change is applied.
\*
\* The code:
\*   crates/database/db/src/merge/merge_handler/composite_persist.rs
\*     register_genesis_owner;
\*   crates/database/db/src/backup/car_import/state.rs store_relationships,
\*     release_unowned;
\*   crates/database/db/src/backup/car_import/record.rs record, release_mark;
\*   crates/database/db/src/backup/car_import/restore/batch.rs heads, publish_created;
\*   crates/database/db/src/merge/merge_handler/protected_update.rs
\*     recover_local_owner_before_update.
\* Only the standard operators on numbers are used.
EXTENDS Naturals

\* Bug names the one guard a RED configuration breaks; "none" breaks nothing.
CONSTANT Bug

\* backup_owner: the owner the backup names, "alice", or "none".
\* step: how far the running import is in the file: nothing yet, the document
\*   merged, the relationships stored, the trailer checked, or recorded.
\* stored: this node holds the document.
\* owner: who owns the document on this node; "none" makes it public.
\* cuts: how often the import was cut off, bounded to keep the model small.
\* leaked: a stranger read a document that has an owner in the backup.
\* applied: a stranger's change was applied.
\* changed: a peer's change was judged after the import finished.
VARIABLES backup_owner, step, stored, owner, cuts, leaked, applied, changed, importer, mark

\* Every variable, for stuttering steps.
vars == <<backup_owner, step, stored, owner, cuts, leaked, applied, changed, importer, mark>>

\* Any backup; nothing is imported yet.
Init == /\ backup_owner \in {"alice", "none"}
        /\ step = "start" /\ stored = FALSE /\ owner = "none"
        /\ importer = "first" /\ mark = "none"
        /\ cuts = 0 /\ leaked = FALSE /\ applied = FALSE /\ changed = FALSE

\* The document merges. One this node does not hold yet gets its genesis's
\* signer as owner; one a cut-off run stored merges nothing again. The
\* "public" bug registers nobody and waits for the relationships.
Merge == /\ step = "start"
         /\ step' = "merged" /\ stored' = TRUE
         /\ owner' = IF stored \/ Bug = "public" THEN owner ELSE "signer"
         /\ mark' = IF ~stored THEN "created"
                    ELSE IF importer = "second" /\ Bug # "missmark" THEN "release" ELSE mark
         /\ UNCHANGED <<backup_owner, cuts, leaked, applied, changed, importer>>

\* The relationships are stored: the backup's owner replaces the signer.
Relate == /\ step = "merged"
          /\ step' = "related"
          /\ owner' = IF backup_owner = "none" THEN owner ELSE backup_owner
          /\ UNCHANGED <<backup_owner, stored, cuts, leaked, applied, changed, importer, mark>>

\* Completing the file and releasing provisional owners share a commit.
Record == /\ step = "related"
          /\ step' = "recorded"
          /\ owner' = IF backup_owner = "none" /\ Bug # "keep"
                         /\ (importer = "first" \/ mark = "release") THEN "none" ELSE owner
          /\ UNCHANGED <<backup_owner, stored, cuts, leaked, applied, changed, importer, mark>>

Early == /\ Bug = "early" /\ step = "merged"
         /\ owner' = "none"
         /\ UNCHANGED <<backup_owner, step, stored, cuts, leaked, applied, changed, importer, mark>>

Cut == /\ step \in {"merged", "related"} /\ cuts < 2
       /\ step' = "start" /\ cuts' = cuts + 1
       /\ importer' \in {importer, "second"}
       /\ UNCHANGED <<backup_owner, stored, owner, leaked, applied, changed, mark>>

\* A stranger reads. Only a document with no owner answers.
Read == /\ stored /\ owner = "none"
        /\ leaked' = (leaked \/ backup_owner # "none")
        /\ UNCHANGED <<backup_owner, step, stored, owner, cuts, applied, changed, importer, mark>>

\* A peer sends a stranger's change. A document with no owner first gets its
\* genesis's signer again, so the change is refused either way. The
\* "norecovery" bug judges the change by the owner as it stands.
Change == /\ stored
          /\ owner' = IF owner = "none" /\ Bug # "norecovery" THEN "signer" ELSE owner
          /\ applied' = (applied \/ owner' = "none")
          /\ changed' = TRUE
          /\ UNCHANGED <<backup_owner, step, stored, cuts, leaked, importer, mark>>

\* Everything that can happen.
Next == Merge \/ Relate \/ Early \/ Record \/ Cut \/ Read \/ Change

\* Start anywhere Init allows and take steps forever, or stand still.
Spec == Init /\ [][Next]_vars

\* Every variable holds a value of its kind.
TypeOK == /\ backup_owner \in {"alice", "none"}
          /\ step \in {"start", "merged", "related", "recorded"}
          /\ stored \in BOOLEAN /\ owner \in {"none", "signer", "alice"}
          /\ importer \in {"first", "second"} /\ mark \in {"none", "created", "release"}
          /\ cuts \in 0..2 /\ leaked \in BOOLEAN /\ applied \in BOOLEAN /\ changed \in BOOLEAN

\* No stranger ever reads a document that has an owner in the backup, also
\* while its import runs or after it was cut off.
INV_NeverPublicMeanwhile == ~leaked

\* A finished import leaves the document the owner it had, and none if it had
\* none. A peer's change to an ownerless one may give it its signer later.
INV_OwnerAsBackup == (step = "recorded" /\ ~changed) => owner = backup_owner

\* A stranger's change is never applied, whether the document has an owner.
INV_StrangerChangeRefused == ~applied
=============================================================================
