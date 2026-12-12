---------------------- MODULE VeraWorkerJournalIdentity ----------------------
\* A worker can reopen the same private files, start a fresh directory using
\* the same signer, or restore an earlier copy. The nonce names the journal
\* lineage, not the signing key and not how recent the files are.
\* Rust: crates/engine/vera/src/vera_rs/worker/journal_identity.rs open; crates/engine/vera/src/vera_rs/worker.rs NativeWorker::{open, journal_id, require_journal}.
CONSTANT Fault
\* These stand for two freshly sampled, distinct 128-bit values.
CONSTANT OriginalNonce, NewNonce
\* Mounted directory, its saved nonce and the nonce exposed by the worker.
VARIABLES directory, disk, visible
\* Use all three values when comparing two states.
vars == <<directory, disk, visible>>

\* An existing journal already had its nonce durably written.
Init == /\ directory = "original"
        /\ disk = OriginalNonce /\ visible = OriginalNonce

\* Reopen the existing files or mount a snapshot of those files.
OpenOriginal ==
  /\ directory' \in {"original", "backup"}
  /\ disk' = OriginalNonce
  /\ visible' = IF Fault = "rotate" THEN NewNonce ELSE OriginalNonce

\* A fresh journal directory contains no nonce, even with the original DID.
OpenEmpty == /\ directory' = "fresh" /\ disk' = "none" /\ visible' = "none"

\* Persist a fresh nonce before any caller can obtain it.
Initialize ==
  /\ directory = "fresh" /\ disk = "none" /\ visible = "none"
  /\ disk' = IF Fault = "early" THEN "none"
              ELSE IF Fault = "reuseDid" THEN OriginalNonce ELSE NewNonce
  /\ visible' = IF Fault = "reuseDid" THEN OriginalNonce ELSE NewNonce
  /\ UNCHANGED directory

\* A crash can lose the cached worker, but does not rewrite its files.
Close == /\ visible' = "none" /\ UNCHANGED <<directory, disk>>

\* Reopening newly initialized files keeps exactly the nonce they recorded.
OpenInitialized == /\ directory = "fresh" /\ disk /= "none"
                   /\ visible' = disk /\ UNCHANGED <<directory, disk>>

\* The snapshots above cover every step of a worker identity's lifetime.
Next == OpenOriginal \/ OpenEmpty \/ Initialize \/ Close \/ OpenInitialized
\* An idle worker may stay still.
Spec == Init /\ [][Next]_vars

\* Original and backup retain the nonce, whether or not the backup has an attempt.
PreservesLineage == directory /= "fresh" /\ visible /= "none" => visible = OriginalNonce
\* A new directory must not impersonate the original, despite retaining its DID.
DistinctDirectory == directory = "fresh" /\ visible /= "none" => visible = NewNonce
\* The cached nonce cannot appear before the disk write completes.
PersistBeforeExpose == visible /= "none" => visible = disk
=============================================================================
