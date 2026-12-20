---- MODULE DownsampleWriteInTxn ----
\* A caller adds a downsample in its transaction. The bootstrap reads the
\* source's one sample and closes that sample's bucket, all before commit.
\* The caller then patches the downsample off, and may patch it back on,
\* before writing the same source document. A write into a closed bucket is
\* late data while the downsample is enabled: the rollup has already counted
\* the bucket and will never read it again, so the write must be refused,
\* exactly as it is once the downsample is committed. The downsample is not in
\* the database's catalog until commit, so the check has to ask the transaction
\* which created downsample definitions are currently enabled. Invalidating
\* the transaction's collection cache must keep the latest staged definition.
\* This models DB::validate_downsample_write in
\* crates/database/db/src/downsample/validate.rs, DB::staged_downsample_plans
\* in crates/database/db/src/downsample/plan.rs and Catalog::created_downsamples
\* in crates/database/db/src/txn/catalog.rs, with Catalog::add,
\* Catalog::add_named, Catalog::mark_created, Catalog::invalidate, Catalog::uncache and
\* Catalog::remove maintaining its staged definitions, after
\* DB::bootstrap_downsamples_with_txn in crates/database/db/src/downsample/execute.rs.
CONSTANT StagedPlans
\* The guard: the write check also sees downsamples the transaction created.
CONSTANT PatchOffUpdatesTracking
\* The guard: patching a created downsample off removes it from the staged set.
CONSTANT PatchOnUpdatesTracking
\* The guard: patching it back on restores it to the staged set.
CONSTANT InvalidateKeepsDefinition
\* The guard: cache invalidation keeps the latest staged definition and its tracked state.
CONSTANT DeleteUpdatesTracking
\* The guard: deleting a version forgets its staged downsample, even if it was uncached.
CONSTANT DeactivateUpdatesTracking
\* The guard: deactivating a version forgets its staged downsample too.
VARIABLES phase, definition, tracked, patched, invalidated, closed, late
\* The transaction phase, latest definition, staged-set membership, the last
\* patch, an invalidation marker, the closed bucket, and an accepted late sample.
vars == <<phase, definition, tracked, patched, invalidated, closed, late>>
\* These are all the tracked values.
Init ==
  \* The source holds one committed sample and no downsample reads it.
  /\ phase = "open"
  /\ definition = "none"
  /\ tracked = FALSE
  /\ patched = "none"
  /\ invalidated = FALSE
  /\ closed = FALSE
  /\ late = FALSE
\* The caller's transaction is open and has added nothing.
AddView ==
  \* The caller adds the downsample, and the bootstrap closes the sample's bucket.
  /\ phase = "open"
  /\ definition = "none"
  /\ ~tracked
  /\ definition' = "enabled"
  /\ tracked' = TRUE
  /\ closed' = TRUE
  /\ UNCHANGED <<phase, patched, invalidated, late>>
\* It exists only in the transaction, enabled in the staged set, with the bucket already counted.
PatchOff ==
  \* The caller patches the created downsample off.
  /\ phase = "open"
  /\ definition = "enabled"
  /\ definition' = "disabled"
  /\ tracked' = IF PatchOffUpdatesTracking THEN FALSE ELSE tracked
  /\ patched' = "off"
  /\ UNCHANGED <<phase, invalidated, closed, late>>
\* The latest definition disables it, and a correct cached-generation update removes it from the staged set.
PatchOn ==
  \* The caller patches the created downsample back on.
  /\ phase = "open"
  /\ definition = "disabled"
  /\ definition' = "enabled"
  /\ tracked' = IF PatchOnUpdatesTracking THEN TRUE ELSE tracked
  /\ patched' = "on"
  /\ UNCHANGED <<phase, invalidated, closed, late>>
\* The latest definition enables it, and a correct update restores it to the staged set.
Invalidate ==
  \* The caller invalidates the collection cache after a staged definition exists.
  /\ phase = "open"
  /\ definition # "none"
  /\ invalidated' = TRUE
  /\ definition' = IF InvalidateKeepsDefinition THEN definition ELSE "none"
  /\ tracked' = IF InvalidateKeepsDefinition THEN tracked ELSE FALSE
  /\ UNCHANGED <<phase, patched, closed, late>>
\* Invalidation keeps the latest staged definition and its tracked state in the correct implementation.
RemoveView ==
  /\ phase = "open" /\ definition \in {"enabled", "disabled"} \* A caller deletes its staged view.
  /\ definition' = "removed" \* No current definition remains.
  /\ tracked' = IF DeleteUpdatesTracking THEN FALSE ELSE tracked \* Deletion is not cache invalidation.
  /\ patched' = "none" /\ invalidated' = FALSE \* Earlier patch and cache checks have ended.
  /\ UNCHANGED <<phase, closed, late>> \* Removing the view does not write its source.
DeactivateView ==
  /\ phase = "open" /\ definition \in {"enabled", "disabled"} \* A caller deactivates its staged view.
  /\ definition' = "inactive" \* The inactive definition no longer governs source writes.
  /\ tracked' = IF DeactivateUpdatesTracking THEN FALSE ELSE tracked \* Deactivation must forget the active plan.
  /\ patched' = "none" /\ invalidated' = FALSE \* The earlier selected definition has ended.
  /\ UNCHANGED <<phase, closed, late>> \* The source row has not changed.
Checked ==
  \* Whether the source-write check finds the downsample.
  IF phase = "committed" THEN definition = "enabled"
  ELSE StagedPlans /\ tracked
\* A committed enabled downsample is in the catalog; before commit, the staged-plan guard decides.
WriteSameBucket ==
  \* The caller moves the sample within the closed bucket.
  /\ phase \in {"open", "committed"}
  /\ ~(Checked /\ closed)
  /\ late' = (closed /\ definition = "enabled")
  /\ UNCHANGED <<phase, definition, tracked, patched, invalidated, closed>>
\* The check refuses a sample in a closed bucket of an enabled downsample it finds.
WriteLaterBucket ==
  \* The caller moves the sample to a bucket after the closed one.
  /\ phase \in {"open", "committed"}
  /\ UNCHANGED vars
\* It is accepted with or without the check, and is never late.
Commit ==
  \* The transaction commits its latest downsample definition and its writes together.
  /\ phase = "open"
  /\ phase' = "committed"
  /\ tracked' = FALSE
  /\ UNCHANGED <<definition, patched, invalidated, closed, late>>
\* After commit the catalog carries the latest definition; the staged set is gone.
Discard ==
  \* The caller abandons the transaction.
  /\ phase = "open"
  /\ phase' = "discarded"
  /\ definition' = "none"
  /\ tracked' = FALSE
  /\ patched' = "none"
  /\ invalidated' = FALSE
  /\ closed' = FALSE
  /\ late' = FALSE
\* Nothing it did is kept.
Next == AddView \/ PatchOff \/ PatchOn \/ Invalidate \/ RemoveView \/ DeactivateView \/ WriteSameBucket \/ WriteLaterBucket \/ Commit \/ Discard \/ UNCHANGED vars
\* Any listed step, or waiting.
Spec == Init /\ [][Next]_vars
\* Start with one sample and take only the listed steps.
\* No write into a bucket an enabled downsample already closed is ever accepted.
INV_NoLateSample == ~late
\* Every counted bucket holds exactly the samples the rollup read.
\* A patched-off created downsample is not checked against a closed bucket.
INV_PatchOffUnchecked == patched = "off" => ~Checked
\* A disabled definition must not leave a staged plan active.
\* A patched-on created downsample is checked again.
INV_PatchOnChecked == patched = "on" => Checked
\* An enabled definition must stay in the staged set.
\* Cache invalidation keeps the latest staged definition.
INV_InvalidatedDefinitionKept == invalidated => definition # "none"
\* An invalidation must not erase the definition a later write check needs.
INV_RemovedUnchecked == definition \in {"removed", "inactive"} => ~Checked
\* A removed or inactive view cannot reject a valid source write.
====
