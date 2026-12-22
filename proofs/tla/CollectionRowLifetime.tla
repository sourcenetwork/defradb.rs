-------------------- MODULE CollectionRowLifetime --------------------
\* One collection can be dropped and added again with the same schema ID.
\* A scan covers documents, deletion markers, generated chunks and view rows.
\* The concurrent publisher here is a view refresh, not a document writer.
\* No old row may end up orphaned or visible in the new collection.
\* A patch can also change just the active version, keeping the root and rows.
\* Rust: crates/database/db/src/collection/ops/delete.rs delete_one_collection,
\* crates/database/db/src/collection/ops/version.rs ensure_collection_empty, retire_collection_root, stage_active_collection_version,
\* crates/database/db/src/database/action.rs retire_view_refresh, retire_active_refresh, retire_root_refresh, register_view_refresh, ActionExecutionLease::acquire, WriteAction::run,
\* crates/database/db/src/txn/registry/collections.rs delete_collections_in_txn_as, set_collection_active_in_txn_as,
\* crates/database/db/src/definition/patch/in_place.rs update_version_in_place,
\* crates/database/db/src/definition/patch/store.rs store_new_version,
\* crates/database/db/src/definition/patch/added.rs store_added_version,
\* crates/database/db/src/definition/patch/mod.rs patch_collection_with_txn,
\* crates/database/db/src/view/paged.rs DB::switch_builds and
\* crates/database/views/src/generation/build.rs write_page, complete_build (the view row writes).
\* Each red test drops just one check.
EXTENDS Naturals
CONSTANTS CheckInactive, ValidateScan, CheckDefinition, CheckRoot, EvictInactive
\* Retire every last version, and check both terminal writes against root and version.
CONSTANTS RetireDocument, CheckFailure
\* Same-root handoffs fence even selections with no durable refresh record.
CONSTANTS RetireRefresh, CheckVersion, BumpGeneration
\* State of the definition, row, deletion, refresh, and cached lookup.
VARIABLES life, active, row, scanned, writer, cached
\* A document may outlive a view. Track the old root and its action separately.
VARIABLES lastView, oldRoot, listed, generation
\* All parts of one snapshot, including an in-flight statement.
vars == <<life, active, row, scanned, writer, cached, lastView, oldRoot, listed, generation>>
\* The original collection can start with or without a row.
Init == /\ life = "old"
        \* The last version may be the view itself or a document sibling.
        /\ lastView \in BOOLEAN
        \* The old collection still owns its root; no refresh has started.
        /\ oldRoot = TRUE /\ listed = "none"
        /\ generation = 0
        \* An inactive last version can have data from a peer.
        /\ active \in BOOLEAN
        \* The scan has to work for both populated and empty collections.
        /\ row \in {"none", "old"}
        \* No deletion has started yet.
        /\ scanned = "none"
        \* The writer has not yet read its input.
        /\ writer = "idle"
        \* Even an inactive definition may have been cached by a sync.
        /\ cached = TRUE
\* Truncate clears view rows; ordinary documents can also be purged.
HasRow == row # "none"
Clear == /\ life = "old" /\ HasRow
         \* Model the last row disappearing.
         /\ row' = "none"
         \* The collection is still present.
         /\ UNCHANGED <<life, active, scanned, writer, cached, lastView, oldRoot, listed, generation>>
\* A delete starts only if the physical row range is empty.
Scan == /\ life = "old" /\ scanned = "none"
        \* The broken active-only check misses an inactive last version.
        /\ (~HasRow \/ (~CheckInactive /\ ~active))
        \* Save whether it was empty so validation can detect a later insert.
        /\ scanned' = IF HasRow THEN "full" ELSE "empty"
        \* A scan has no visible effects.
        /\ UNCHANGED <<life, active, row, writer, cached, lastView, oldRoot, listed, generation>>
\* A final deletion retires the root and its refresh record in the same write.
Retire == /\ UNCHANGED lastView
          \* The broken guard checks only for a view in this batch.
          /\ oldRoot' = ~(lastView \/ RetireDocument)
          \* When the root goes away, so does its pending or failed refresh.
          /\ listed' = IF oldRoot' THEN listed ELSE "none"
          \* A missing generation key reads as zero.
          /\ generation' = IF oldRoot' THEN generation ELSE 0
\* An insert committed after an empty scan invalidates the removal.
Drop == /\ life = "old" /\ scanned # "none"
        \* Omitting validation lets the writer win and the delete still commit.
        /\ (~ValidateScan \/ (HasRow = (scanned = "full")))
        \* Removing a definition does not itself delete documents.
        /\ life' = "gone"
        \* There are no siblings left.
        /\ Retire
        \* The ordered callback evicts this collection ID.
        /\ cached' = (~active /\ ~EvictInactive)
        \* The scan is consumed.
        /\ scanned' = "none"
        \* A pending writer might still try to publish.
        /\ UNCHANGED <<active, row, writer>>
\* Recreating an identical view uses a fresh cache root even with the same CID.
Recreate == /\ life = "gone"
            \* The collection and cache are visible again.
            /\ life' = "new" /\ cached' = TRUE
            \* Any old data would still be present.
            /\ UNCHANGED <<active, row, scanned, writer, lastView, oldRoot, listed, generation>>
\* One patch can drop the last version and install a replacement in one commit.
Replace == /\ life = "old" /\ scanned # "none"
           \* As with a separate drop, a new row invalidates the empty scan.
           /\ (~ValidateScan \/ (HasRow = (scanned = "full")))
           \* The new lifetime owns its own root and is visible by name.
           /\ life' = "new" /\ cached' = TRUE
           \* The old lifetime loses both its root and its action.
           /\ Retire
           \* The patch completes without giving a waiting refresh a turn.
           /\ scanned' = "none" /\ UNCHANGED <<active, row, writer>>
Rolled == life \in {"rolled", "rolledFailed"}
Reactivated == life \in {"reactivated", "reactivatedFailed"}
\* One roll and one return to the original version bound generation to 0..2.
\* The mutant skips the bump when there is no status to retire.
Handoff == /\ listed' = IF RetireRefresh THEN "none" ELSE listed
           /\ generation' = IF BumpGeneration \/ listed # "none" THEN generation + 1 ELSE generation
           /\ UNCHANGED <<active, row, scanned, writer, cached, lastView, oldRoot>>
Roll == /\ life = "old" /\ active /\ lastView /\ scanned = "none"
        /\ life' = "rolled"
        /\ Handoff
Reactivate == /\ Rolled
              /\ life' = "reactivated"
              /\ Handoff
\* Selection is only possible in the initial lifetime before either handoff,
\* so the captured generation is always zero, even with no status key.
SelectionMatches == ~Rolled /\ generation = 0
SelectedCurrent == oldRoot /\ SelectionMatches
Select == /\ life = "old" /\ writer = "idle"
          \* The old version is known, but no lease or record exists yet.
          /\ writer' = "selected"
          \* Selection does not change the durable action.
          /\ UNCHANGED <<life, active, row, scanned, cached, lastView, oldRoot, listed, generation>>
\* Each registration attempt checks the selected active version and root before writing.
Prepare == /\ writer = "selected"
           \* Without this check a late start can erase a replacement's failure.
           /\ (~CheckDefinition \/ SelectedCurrent)
           \* Registration and the in-progress action commit together.
           /\ writer' = "ready" /\ listed' = "old"
           \* Nothing has been published yet.
           /\ UNCHANGED <<life, active, row, scanned, cached, lastView, oldRoot, generation>>
\* Only a lease for the same root, version and generation can block a refresh.
LeaseFree == writer \notin {"ready", "published"} \/ ~SelectedCurrent
CurrentFail == /\ life \in {"new", "rolled", "reactivated"} /\ LeaseFree
               \* Record an error which no stale caller is allowed to clear.
               /\ life' = CASE Rolled -> "rolledFailed"
                            [] Reactivated -> "reactivatedFailed"
                            [] OTHER -> "failed"
               /\ listed' = "current"
               \* The old writer may still register or finish.
               /\ UNCHANGED <<active, row, scanned, writer, cached, lastView, oldRoot, generation>>
\* A failed refresh checks the current version and root on the attempt that commits.
Fail == /\ writer = "ready"
        \* A stale lease cannot overwrite the current error.
        /\ listed' = IF SelectedCurrent \/ ~CheckFailure THEN "old" ELSE listed
        \* The old writer has stopped.
        /\ writer' = "done"
        \* A failure never publishes a row.
        /\ UNCHANGED <<life, active, row, scanned, cached, lastView, oldRoot, generation>>
\* Publish abstracts the view refresh's commit, including root validation.
\* Document writes instead read CollectionKey and CollectionNameKey in their
\* transaction and conflict at commit if deletion intervenes. That two-phase
\* path is checked by the DB conflict tests, not this transition.
Publish == /\ writer = "ready"
           \* The root-only mutant omits both version and generation validation.
           /\ (~CheckRoot \/ oldRoot)
           /\ (~CheckVersion \/ SelectionMatches)
           \* History, not the implementation's generation, determines staleness.
           /\ row' = IF Rolled \/ Reactivated THEN "stale" ELSE "old"
           /\ writer' = "published"
           \* A staged deletion still needs to validate its scan.
           /\ UNCHANGED <<life, active, scanned, cached, lastView, oldRoot, listed, generation>>
\* A truncate and replacement can occur before the old writer reports success.
Complete == /\ writer = "published"
            \* Completion cannot clear an error recorded by the new version.
            /\ listed' = IF SelectedCurrent \/ ~CheckFailure THEN "none" ELSE listed
            \* The lease ends even if the selection is stale.
            /\ writer' = "done"
            \* No cache rows or definitions are changed by settlement.
            /\ UNCHANGED <<life, active, row, scanned, cached, lastView, oldRoot, generation>>
\* Try all orders, including a writer that prepares after the scan.
Next == Clear \/ Scan \/ Drop \/ Recreate \/ Replace \/ Roll \/ Reactivate
        \/ Select \/ Prepare \/ CurrentFail \/ Publish \/ Complete \/ Fail
\* Doing nothing is also allowed when a participant is finished.
Spec == Init /\ [][Next]_vars
\* A row from the old lifetime always has its old definition.
OriginalRoot == life = "old" \/ Rolled \/ Reactivated
Owned == HasRow => OriginalRoot
\* Old rows may survive a roll, but the old writer cannot republish them.
Fresh == row # "stale"
\* A deleted ID is never left in the process lookup cache.
Published == cached = (life # "gone")
\* A roll or reactivation keeps the old root, but not the old action.
\* Neither kind of stale lease can block a new refresh or alter its error.
Retired == /\ oldRoot = OriginalRoot
           /\ life \in {"new", "rolled", "reactivated"} => LeaseFree
           /\ CASE life = "old" -> TRUE
                [] life \in {"failed", "rolledFailed", "reactivatedFailed"} -> listed = "current"
                [] OTHER -> listed = "none"
=====================================================================
