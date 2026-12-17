---------------------- MODULE CollectionVersionRepair ----------------------
\* A startup repair removes only an index entry known to have no matching
\* definition. It must first accept the store's format. Another writer may
\* install a definition after the repair reads, so the engine validates that
\* read at commit. Replacing a migration placeholder removes its old index in
\* the same write. An unreadable definition is not evidence of an orphan.
\* Rust: crates/database/db/src/definition/version_index_repair.rs
\* repair_orphaned_collection_version_indexes;
\* crates/database/db/src/database/mod.rs DB::finish_open;
\* crates/database/db/src/collection/ops/create.rs DB::create_collection_with_txn;
\* crates/database/db/src/merge/merge_handler/definition.rs
\* DbMergeHandler::process_collection_definition_delta_merge.
\* crates/database/db/src/definition/patch/store.rs DB::store_new_version.
EXTENDS Naturals
\* Each constant disables one production guard for a counterexample.
CONSTANTS CheckFormatFirst, ValidateRead, KeepUnreadable, RemoveOldIndex,
          \* Unknown key bytes stay untouched; replacement reads belong to their write transaction.
          CheckKey, ReadReplacementInside
\* The store, the repair's snapshot, and the placeholder's separate index.
VARIABLES supported, phase, definition, revision, observed, readRevision,
          installed, wrote, unsafeRemoval, replaced, oldIndex, readableKey, replacement
\* The complete state used to allow harmless stuttering steps.
vars == <<supported, phase, definition, revision, observed, readRevision,
          installed, wrote, unsafeRemoval, replaced, oldIndex, readableKey, replacement>>
\* These are the four outcomes of reading a stored definition.
Definitions == {"missing", "mismatch", "matching", "unreadable"}
\* Only absence or a decoded collection mismatch justifies removal.
Orphan(value) == value \in {"missing", "mismatch"}
\* Every possible stored definition and format is checked.
Init == /\ supported \in BOOLEAN
        \* Invalid UTF-8 cannot identify the definition an index belongs to.
        /\ readableKey \in BOOLEAN
        /\ definition \in Definitions
        /\ phase = "start"
        /\ revision = 0
        /\ observed = "missing"
        /\ readRevision = 0
        /\ installed = FALSE
        /\ wrote = FALSE
        /\ unsafeRemoval = FALSE
        /\ replaced = FALSE
        \* A replacement may first observe no placeholder, or one already installed.
        /\ replacement \in [stage : {"start"}, present : BOOLEAN, revision : {0},
                             observed : {FALSE}, readRevision : {0}, installed : {FALSE}]
        \* The separate old index exists exactly when its placeholder does.
        /\ oldIndex = replacement.present
\* A compatible store completes the format and parts checks before repair.
Check == /\ phase = "start"
         /\ phase' = IF supported THEN "partsReady" ELSE "refused"
         /\ UNCHANGED <<supported, definition, revision, observed, readRevision,
                         installed, wrote, unsafeRemoval, replaced, oldIndex, readableKey, replacement>>
\* The faulty early-repair configuration may read before the format check.
Read == /\ phase = "partsReady" \/ (~CheckFormatFirst /\ phase = "start")
        \* A lossy key would read a different, absent definition instead.
        /\ observed' = IF readableKey THEN definition ELSE "missing"
        /\ readRevision' = revision
        /\ phase' = "read"
        /\ UNCHANGED <<supported, definition, revision, installed, wrote,
                        unsafeRemoval, replaced, oldIndex, readableKey, replacement>>
\* A concurrent registration turns the candidate into a live matching entry.
Install == /\ phase = "read" /\ ~installed
           /\ definition' = "matching"
           /\ revision' = revision + 1
           /\ installed' = TRUE
           /\ UNCHANGED <<supported, phase, observed, readRevision, wrote,
                           unsafeRemoval, replaced, oldIndex, readableKey, replacement>>
\* Removal uses only this transaction's validated definition read.
Commit == /\ phase = "read"
          /\ LET valid == ~ValidateRead \/ readRevision = revision
                 remove == valid /\ (~CheckKey \/ readableKey) /\ (Orphan(observed) \/
                              (~KeepUnreadable /\ observed = "unreadable"))
             IN /\ wrote' = (wrote \/ remove)
                /\ unsafeRemoval' = (unsafeRemoval \/ (remove /\ (~readableKey \/ ~Orphan(definition))))
          \* The engine retries a conflict from a fresh snapshot, never reports it as success.
          /\ phase' = IF ~ValidateRead \/ readRevision = revision THEN "done" ELSE "partsReady"
          /\ UNCHANGED <<supported, definition, revision, observed, readRevision,
                          installed, replaced, oldIndex, readableKey, replacement>>
\* Exhausting the engine's configured retry budget fails open without this attempt writing.
FailConflict == /\ phase = "read" /\ readRevision # revision
                /\ phase' = "failed"
                /\ UNCHANGED <<supported, definition, revision, observed, readRevision,
                                installed, wrote, unsafeRemoval, replaced, oldIndex, readableKey, replacement>>
\* Local create, synced create and a patch read the existing version before replacing it.
ReadReplacement == /\ supported /\ phase = "partsReady" /\ ~replaced
                   /\ replacement.stage = "start"
                   /\ replacement' = [replacement EXCEPT !.stage = "read",
                                        !.observed = replacement.present,
                                        !.readRevision = replacement.revision]
                   /\ UNCHANGED <<supported, phase, definition, revision, observed, readRevision,
                                   installed, wrote, unsafeRemoval, replaced, oldIndex, readableKey>>
\* A placeholder may commit after that read, creating an index the replacement must remove.
InstallPlaceholder == /\ replacement.stage = "read" /\ ~replaced
                      /\ ~replacement.installed /\ ~replacement.present
                      /\ replacement' = [replacement EXCEPT !.present = TRUE,
                                           !.revision = @ + 1, !.installed = TRUE]
                      /\ oldIndex' = TRUE
                      /\ UNCHANGED <<supported, phase, definition, revision, observed, readRevision,
                                      installed, wrote, unsafeRemoval, replaced, readableKey>>
\* A transactional read conflicts with that installation; an outside read misses it.
Replace == /\ supported /\ replacement.stage = "read" /\ ~replaced
           /\ LET valid == ~ValidateRead \/ ~ReadReplacementInside \/
                            replacement.readRevision = replacement.revision
              IN IF valid
                    THEN /\ replaced' = TRUE
                         /\ oldIndex' = oldIndex /\ ~(RemoveOldIndex /\ replacement.observed)
                         /\ wrote' = TRUE
                         /\ replacement' = [replacement EXCEPT !.stage = "done"]
                    \* This replacement attempt returns its conflict without writing.
                    ELSE /\ replacement' = [replacement EXCEPT !.stage = "failed"]
                         /\ UNCHANGED <<replaced, oldIndex, wrote>>
           /\ UNCHANGED <<supported, phase, definition, revision, observed,
                           readRevision, installed, unsafeRemoval, readableKey>>
\* The environment may interleave its one registration with startup repair.
Next == Check \/ Read \/ Install \/ Commit \/ FailConflict \/ ReadReplacement \/ InstallPlaceholder \/ Replace
\* Every step is one atomic action, or no change at all.
Spec == Init /\ [][Next]_vars
\* A store this build cannot read is never modified by the repair.
INV_RefusedUntouched == ~supported => ~wrote
\* A live or unreadable definition never loses its version index.
INV_KnownOrphanOnly == ~unsafeRemoval
\* A replaced placeholder cannot leave its old collection's index behind.
INV_NoStalePlaceholderIndex == replaced => ~oldIndex
=============================================================================
