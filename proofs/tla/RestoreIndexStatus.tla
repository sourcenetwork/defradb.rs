---------------------- MODULE RestoreIndexStatus ----------------------
\* A synced sibling fills the cache. Deleting it puts the registered version
\* back, while that version's index can finish building at any time. The
\* sibling on disk and the cached offer need not describe the same indexes.
\* Rust: crates/database/db/src/collection/ops/version.rs
\* DeleteVersions::delete_collection_version_with_txn and crates/database/db/src/collection/mod.rs
\* Collection::with_current_index_actions.
CONSTANT ValidateAll  \* The broken path skips indexes shared on disk.
VARIABLES shared, built, cached, snapshot, restored  \* Disk, cache, and deletion state.
vars == <<shared, built, cached, snapshot, restored>>  \* One snapshot of the model.
Init == /\ shared \in BOOLEAN  \* The stored sibling might declare this index.
        /\ built = "building"  \* The backfill starts unfinished.
        /\ cached \in {"building", "missing"}  \* The offer may lack the index.
        /\ snapshot = "none"  \* No deletion has read the status yet.
        /\ restored = FALSE  \* The sibling still owns the cache slot.
Read == /\ ~restored /\ snapshot = "none"  \* Start a deletion attempt.
        /\ snapshot' = built  \* Read the surviving version's build status.
        /\ UNCHANGED <<shared, built, cached, restored>>  \* No writes yet.
Settle == /\ built = "building"  \* The backfill can finish once.
          /\ built' = "done"  \* Its action record is gone.
          /\ cached' = IF cached = "missing" THEN cached ELSE "done"  \* Publish for known indexes.
          /\ UNCHANGED <<shared, snapshot, restored>>  \* An old read stays old.
Restore == /\ ~restored /\ snapshot # "none"  \* Finish the pending attempt.
           /\ restored' = (snapshot = built \/ (~ValidateAll /\ shared))  \* Reject a stale read.
           /\ cached' = IF restored' /\ cached = "missing" THEN snapshot ELSE cached  \* Carry a known status.
           /\ snapshot' = "none"  \* An aborted attempt can start over.
           /\ UNCHANGED <<shared, built>>  \* Only settlement changes the action.
Next == Read \/ Settle \/ Restore  \* Try both commit orders and a retry.
Spec == Init /\ [][Next]_vars  \* Finished participants can stop.
\* Once restored, the registered version always exposes the real build status.
INV_RestoredStatus == restored => cached = built
=======================================================================
