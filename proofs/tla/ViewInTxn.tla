---- MODULE ViewInTxn ----
\* A caller replaces a view's rows. Its transaction can see the replacement
\* before anyone else. Failure or conflict must not publish cleared rows.
\* A bootstrap or a collection registration may need a remote input. Only after undoing its statement
\* may it go get that input. This models:
\*   crates/database/db/src/view/builds.rs DB::build_views_on_commit
\*   crates/database/db/src/txn/registry/views.rs DB::stage_view,
\*     DbTransactionRegistry::add_view_collections and refresh_views_in_txn
\*   crates/database/db/src/downsample/execute.rs DB::bootstrap_downsamples_with_txn
EXTENDS Naturals
CONSTANT Atomic, Rollback, OwnReads, BuildInTxn \* Each switch keeps one safety rule on.
VARIABLES phase, durable, local \* The step, outside rows, and caller's rows.
vars == <<phase, durable, local>> \* These are all the pieces of state.
Init == \* Start with the old cache; the caller has already written a source row.
  /\ phase = "start" /\ durable = 1 /\ local = 1 \* 1 is old; 2 includes that row.
Clear == \* The rebuild first removes the old rows.
  /\ phase = "start" /\ phase' = "cleared" /\ local' = 0 \* An empty cache is 0.
  /\ durable' = IF Atomic THEN durable ELSE 0 \* Never publish a clear alone.
Build == \* Build against the caller's state, not the published source.
  /\ phase = "cleared" /\ phase' = "built" \* The statement succeeds here.
  /\ local' = IF OwnReads THEN 2 ELSE 1 \* Reading outside would miss the row.
  /\ UNCHANGED durable \* No other caller sees the build yet.
Fail == \* A build error restores the statement savepoint.
  /\ phase = "cleared" /\ phase' = "failed" \* The caller can still commit.
  /\ local' = IF Rollback THEN 1 ELSE local \* It must not commit cleared rows.
  /\ UNCHANGED durable \* Error does not publish anything.
NeedInput == \* A view can discover it needs a key, signature, or external ACP registration.
  /\ phase = "cleared" /\ phase' = "needs input" \* End the current statement first.
  /\ local' = IF Rollback THEN 1 ELSE local \* Do not hold half-built state while waiting.
  /\ UNCHANGED durable \* The caller cannot publish this attempt.
ProvideInput == \* The caller obtains the input outside the attempt and can try again.
  /\ phase = "needs input" /\ phase' = "start" \* Start from the restored state.
  /\ UNCHANGED <<durable, local>> \* Getting an input is not a database write.
Commit == \* The database publishes the whole surviving statement together.
  /\ phase \in {"built", "failed"} \/ (~BuildInTxn /\ phase = "cleared") \* A clear alone cannot commit.
  /\ phase' = "committed" /\ durable' = local /\ UNCHANGED local \* One publication.
Retry == \* A conflict restarts from the old published state.
  /\ phase = "built" /\ phase' = "start" /\ local' = durable \* Drop the attempt.
  /\ UNCHANGED durable \* A conflict publishes nothing.
Discard == \* An explicit caller can also abandon its transaction.
  /\ phase \in {"built", "failed"} /\ phase' = "discarded" \* Stop without publishing.
  /\ UNCHANGED <<durable, local>> \* Outside readers keep the old rows.
Next == Clear \/ Build \/ Fail \/ NeedInput \/ ProvideInput \/ Commit \/ Retry \/ Discard \* The possible steps.
Spec == Init /\ [][Next]_vars \* The caller may wait between any two steps.
INV_Isolated == phase # "committed" => durable = 1 \* Outside sees old until commit.
INV_OwnWrites == phase = "built" => local = 2 \* A successful build sees prior writes.
INV_Savepoint == phase \in {"failed", "needs input"} => local = 1 \* An unfinished build leaves the old rows.
INV_WholeCommit == phase = "committed" => durable # 0 \* The commit never leaves a clear awaiting a build.
====
