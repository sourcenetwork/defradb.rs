----------------------------- MODULE ChunkTail ------------------------------
\* A writer splits a new value and clears surplus old chunks. It must never
\* delete a fresh chunk or start a write beyond the 256-chunk limit.
\* Rust: crates/engine/storage/src/stores/datastore.rs extra_chunks, DatastoreTxn::put_chunked
EXTENDS Naturals                                               \* Count indices without byte narrowing.
CONSTANT Fault                                                 \* Pick a faulty range or guard.
VARIABLES phase, count, refused, written, removed                 \* Observable write and cleanup sets.
vars == <<phase,count,refused,written,removed>>                  \* Complete state.
Init == /\ phase = "put" /\ count \in {2,254,255,256,257}       \* A full old value and a new request.
        /\ refused = FALSE /\ written = {} /\ removed = {}       \* Neither operation has started.
Put == /\ phase = "put"                                       \* Check size before writing.
       /\ refused' = (IF Fault = "cap" THEN count >= 256 ELSE count > 256) \* Allow all byte indices.
       /\ written' = IF refused' /\ Fault # "late" THEN {} ELSE 0..(count-1) \* No write on refusal.
       /\ phase' = IF refused' THEN "done" ELSE "trim"          \* Successful puts clean their tails.
       /\ UNCHANGED <<count,removed>>                           \* Cleanup has not started.
Trim == /\ phase = "trim" /\ phase' = "done"                   \* Old indices fill the entire keyspace.
        /\ LET first == IF Fault = "byte" THEN count % 256 ELSE count IN \* Keep the start as a count.
           removed' = first..(IF Fault = "last" THEN 254 ELSE 255) \* Visit every surplus index.
        /\ UNCHANGED <<count,refused,written>>                  \* Keep evidence of each write.
Next == Put \/ Trim                                            \* Stop at refusal or after cleanup.
\* Cleanup must never overlap fresh indices or leave any old tail after success.
INV_Chunks == phase = "done" =>                               \* Check all index sets, not just the number of chunks.
    /\ refused = (count > 256)                                 \* Exactly the excess requests fail.
    /\ IF refused THEN written = {} /\ removed = {}             \* No partial write on refusal.
       ELSE written \cap removed = {} /\ written \cup removed = 0..255 \* Every old slot is replaced or deleted once.
Spec == Init /\ [][Next]_vars                                  \* Permit pauses.
=============================================================================
