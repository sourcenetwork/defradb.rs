---------------------- MODULE VeraPreparationStaging -----------------------
\* A worker may crash or fail while the credential-bearing reservation is
\* still in its temporary file. The next worker cannot serve until that
\* specific file is removed. A failed write returns its primary error.
\* Rust: crates/engine/vera/src/vera_rs/worker/preparation_binding.rs Bindings::{open, write}; crates/engine/vera/src/vera_rs/outcome_note.rs {persist_before_rename, remove_staging}.

\* Select the rule to break, or leave both cleanup rules enabled.
CONSTANT Fault
\* The worker is usable, writing, or stopped; staged says the file exists.
\* missed records an error path that never tried cleanup.
VARIABLES phase, staged, missed
\* The state that stutters between these discrete events.
vars == <<phase, staged, missed>>

\* A newly opened worker has no temporary file.
Init == /\ phase = "usable" /\ staged = FALSE /\ missed = FALSE

\* The write has created the temporary file but not renamed it yet.
Stage == /\ phase = "usable"
         /\ phase' = "writing" /\ staged' = TRUE /\ UNCHANGED missed

\* A successful rename consumes the temporary file.
Replace == /\ phase = "writing"
           /\ phase' = "usable" /\ staged' = FALSE /\ UNCHANGED missed

\* If an in-process failure can clean up, remove the file immediately.
WriteFails == /\ phase = "writing" /\ phase' = "stopped"
              /\ staged' = (Fault = "skipFailedWriteCleanup")
              /\ missed' = (Fault = "skipFailedWriteCleanup")

\* Power loss or a refusal to unlink leaves the file for reopen.
Interrupted == /\ phase = "writing" /\ phase' = "stopped"
               /\ UNCHANGED <<staged, missed>>

\* An open that cannot remove the file returns an error and stays stopped.
ReopenFails == /\ phase = "stopped" /\ staged /\ UNCHANGED vars

\* Before exposing a new worker, remove the abandoned temporary file.
Reopen == /\ phase = "stopped" /\ phase' = "usable"
          /\ staged' = (staged /\ Fault = "skipReopenCleanup")
          /\ UNCHANGED missed

\* Only these events change the writer and file.
Next == Stage \/ Replace \/ WriteFails \/ Interrupted \/ ReopenFails \/ Reopen
\* Idle steps do not change the filesystem.
Spec == Init /\ [][Next]_vars

\* A reported write error never skips its immediate cleanup attempt.
FailureTriesCleanup == ~missed
\* No worker can serve while the temporary file still exists.
UsableHasNoStaging == phase = "usable" => ~staged
=============================================================================
