---- MODULE ViewCacheReplacement ----
\* A refresh evaluates the source before replacing the view cache. Readers
\* can keep reading the old cache while it runs. If evaluation fails, the
\* old cache stays available.
\* Rust correspondence: crates/database/db/src/view/ops.rs DB::build_view_cache;
\* crates/database/db/src/view/cache_replace.rs ReplaceViewCache::run.
\* Each switch removes one check that keeps the visible cache complete.
CONSTANTS ClearFirst, ClearOnFailure, SkipValidation
\* Cache is visible. The last published result records what readers should see.
VARIABLES cache, pending, published, changed

\* Start with a complete result named old and no refresh in progress.
Init == /\ cache = "old"
        /\ pending = "idle"
        /\ published = cache
        /\ changed = FALSE

\* Start evaluation. The first bug makes the clearing step visible here.
Prepare == /\ pending = "idle"
           /\ pending' = "building"
           /\ cache' = IF ClearFirst THEN "empty" ELSE cache
           /\ UNCHANGED <<published, changed>>

\* On failure leave the cache alone unless the second bug clears it.
Abort == /\ pending = "building"
         /\ pending' = "idle"
         /\ cache' = IF ClearOnFailure THEN "empty" ELSE cache
         /\ UNCHANGED <<published, changed>>

\* Evaluation succeeds and the transaction scans the current cache prefix.
Scan == /\ pending = "building"
        /\ pending' = "scanned"
        /\ changed' = FALSE
        /\ UNCHANGED <<cache, published>>

\* Another refresh commits more rows after the scan.
Interfere == /\ pending = "scanned"
             /\ cache' = "larger"
             /\ published' = cache'
             /\ changed' = TRUE
             /\ UNCHANGED pending

\* A conflicting attempt starts over and scans the new cache before writing.
Retry == /\ pending = "scanned"
         /\ changed
         /\ changed' = FALSE
         /\ UNCHANGED <<cache, published, pending>>

\* Publish a complete result only if the scanned key range still matches.
Publish == /\ pending = "scanned"
           /\ ~changed \/ SkipValidation
           /\ published' \in {"new", "empty"}
           \* A stale scan misses the rows that the other refresh inserted.
           /\ cache' = IF changed THEN "stale tail" ELSE published'
           /\ pending' = "idle"
           /\ UNCHANGED changed

\* The node can take a refresh step or leave all state alone.
Spec == Init /\ [][Prepare \/ Abort \/ Scan \/ Interfere \/ Retry \/ Publish]_<<cache, pending, published, changed>>

\* A reader sees exactly the last result published by a successful refresh.
CompleteCache == cache = published
====
