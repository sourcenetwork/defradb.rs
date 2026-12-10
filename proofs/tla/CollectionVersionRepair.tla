---------------------- MODULE CollectionVersionRepair ----------------------
\* A startup repair removes only an index entry known to have no matching
\* definition. It must first accept the store's format. Another writer may
\* install a definition after the repair reads, so the engine validates that
\* read at commit. Replacing a migration placeholder removes its old index in
\* the same write. An unreadable definition is not evidence of an orphan.
\* Rust: crates/database/db/src/definition/loader.rs
\* repair_orphaned_collection_version_indexes;
\* crates/database/db/src/database/mod.rs DB::finish_open;
\* crates/database/db/src/collection/ops/create.rs DB::create_collection_with_txn;
\* crates/database/db/src/merge/merge_handler/definition.rs
\* DbMergeHandler::process_collection_definition_delta_merge.
EXTENDS Naturals
\* Each constant disables one production guard for a counterexample.
CONSTANTS CheckFormatFirst, ValidateRead, KeepUnreadable, RemoveOldIndex
\* The store, the repair's snapshot, and the placeholder's separate index.
VARIABLES supported, phase, definition, revision, observed, readRevision,
          installed, wrote, unsafeRemoval, replaced, oldIndex
\* The complete state used to allow harmless stuttering steps.
vars == <<supported, phase, definition, revision, observed, readRevision,
          installed, wrote, unsafeRemoval, replaced, oldIndex>>
\* These are the four outcomes of reading a stored definition.
Definitions == {"missing", "mismatch", "matching", "unreadable"}
\* Only absence or a decoded collection mismatch justifies removal.
Orphan(value) == value \in {"missing", "mismatch"}
\* Every possible stored definition and format is checked.
Init == /\ supported \in BOOLEAN
        /\ definition \in Definitions
        /\ phase = "start"
        /\ revision = 0
        /\ observed = "missing"
        /\ readRevision = 0
        /\ installed = FALSE
        /\ wrote = FALSE
        /\ unsafeRemoval = FALSE
        /\ replaced = FALSE
        /\ oldIndex = TRUE
\* A compatible store completes the format and parts checks before repair.
Check == /\ phase = "start"
         /\ phase' = IF supported THEN "partsReady" ELSE "refused"
         /\ UNCHANGED <<supported, definition, revision, observed, readRevision,
                         installed, wrote, unsafeRemoval, replaced, oldIndex>>
\* The faulty early-repair configuration may read before the format check.
Read == /\ phase = "partsReady" \/ (~CheckFormatFirst /\ phase = "start")
        /\ observed' = definition
        /\ readRevision' = revision
        /\ phase' = "read"
        /\ UNCHANGED <<supported, definition, revision, installed, wrote,
                        unsafeRemoval, replaced, oldIndex>>
\* A concurrent registration turns the candidate into a live matching entry.
Install == /\ phase = "read" /\ ~installed
           /\ definition' = "matching"
           /\ revision' = revision + 1
           /\ installed' = TRUE
           /\ UNCHANGED <<supported, phase, observed, readRevision, wrote,
                           unsafeRemoval, replaced, oldIndex>>
\* Removal uses only this transaction's validated definition read.
Commit == /\ phase = "read"
          /\ LET valid == ~ValidateRead \/ readRevision = revision
                 remove == valid /\ (Orphan(observed) \/
                              (~KeepUnreadable /\ observed = "unreadable"))
             IN /\ wrote' = (wrote \/ remove)
                /\ unsafeRemoval' = (unsafeRemoval \/ (remove /\ ~Orphan(definition)))
          /\ phase' = "done"
          /\ UNCHANGED <<supported, definition, revision, observed, readRevision,
                          installed, replaced, oldIndex>>
\* Local create and synced create replace a placeholder and its index together.
Replace == /\ supported /\ phase = "partsReady" /\ ~replaced
           /\ replaced' = TRUE
           /\ oldIndex' = ~RemoveOldIndex
           /\ wrote' = TRUE
           /\ UNCHANGED <<supported, phase, definition, revision, observed,
                           readRevision, installed, unsafeRemoval>>
\* The environment may interleave its one registration with startup repair.
Next == Check \/ Read \/ Install \/ Commit \/ Replace
\* Every step is one atomic action, or no change at all.
Spec == Init /\ [][Next]_vars
\* A store this build cannot read is never modified by the repair.
INV_RefusedUntouched == ~supported => ~wrote
\* A live or unreadable definition never loses its version index.
INV_KnownOrphanOnly == ~unsafeRemoval
\* A replaced placeholder cannot leave its old collection's index behind.
INV_NoStalePlaceholderIndex == replaced => ~oldIndex
=============================================================================
