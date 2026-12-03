---- MODULE DownsampleWriteInTxn ----
\* A caller adds a downsample in its transaction. The bootstrap reads the
\* source's one sample and closes that sample's bucket, all before commit.
\* The caller then writes the same source document again in the same
\* transaction. A write into the closed bucket is late data: the rollup has
\* already counted the bucket and will never read it again, so the write must
\* be refused, exactly as it is once the downsample is committed. The
\* downsample is not in the database's catalog until the commit, so the check
\* has to ask the transaction which downsamples it created.
\* This models DB::validate_downsample_write in
\* crates/database/db/src/downsample/validate.rs, DB::staged_downsample_plans
\* in crates/database/db/src/downsample/plan.rs and Catalog::created_downsamples
\* in crates/database/db/src/txn/catalog.rs, after
\* DB::bootstrap_downsamples_with_txn in crates/database/db/src/downsample/execute.rs.
CONSTANT StagedPlans \* The guard: the write check also sees downsamples the transaction created.
VARIABLES phase, rollup, closed, late \* The transaction, the downsample, its closed bucket, and an accepted late sample.
vars == <<phase, rollup, closed, late>> \* These are all the tracked values.
Init == \* The source holds one committed sample and no downsample reads it.
  /\ phase = "open" /\ rollup = "none" \* The caller's transaction is open and has added nothing.
  /\ closed = FALSE /\ late = FALSE \* No bucket is closed, so no sample can be late.
AddView == \* The caller adds the downsample, and the bootstrap closes the sample's bucket.
  /\ phase = "open" /\ rollup = "none" \* One downsample is added, once.
  /\ rollup' = "staged" /\ closed' = TRUE \* It exists only in the transaction, with the bucket already counted.
  /\ UNCHANGED <<phase, late>> \* Adding the view writes no source sample.
Checked == IF StagedPlans THEN rollup # "none" ELSE rollup = "committed" \* Whether the write check finds the downsample: the committed-catalog bug misses a staged one.
WriteSameBucket == \* The caller moves the sample within the closed bucket.
  /\ phase \in {"open", "committed"} \* In the transaction, or in a later write after its commit.
  /\ ~(Checked /\ closed) \* The check refuses a sample in a closed bucket of a downsample it finds.
  /\ late' = closed \* An accepted write into a closed bucket is a sample the rollup never counts.
  /\ UNCHANGED <<phase, rollup, closed>> \* A source write changes no downsample.
WriteLaterBucket == \* The caller moves the sample to a bucket after the closed one.
  /\ phase \in {"open", "committed"} \* In the transaction, or after its commit.
  /\ UNCHANGED vars \* It is accepted with or without the check, and is never late.
Commit == \* The transaction commits its downsample and its writes together.
  /\ phase = "open" /\ phase' = "committed" \* The caller commits once.
  /\ rollup' = IF rollup = "staged" THEN "committed" ELSE rollup \* A staged downsample enters the database's catalog.
  /\ UNCHANGED <<closed, late>> \* Committing changes neither the bucket nor what was accepted.
Discard == \* The caller abandons the transaction.
  /\ phase = "open" /\ phase' = "discarded" \* Nothing it did is kept.
  /\ rollup' = "none" /\ closed' = FALSE /\ late' = FALSE \* The downsample, its bucket and its writes are gone.
Next == AddView \/ WriteSameBucket \/ WriteLaterBucket \/ Commit \/ Discard \/ UNCHANGED vars \* Any listed step, or waiting.
Spec == Init /\ [][Next]_vars \* Start with one sample and take only the listed steps.
\* No write into a bucket a downsample already closed is ever accepted.
INV_NoLateSample == ~late \* Every counted bucket holds exactly the samples the rollup read.
====
