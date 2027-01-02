---- MODULE VectorSweepDrop ----
\* The story, in plain words.
\*
\* A node keeps a code cache per DiskANN index, in one registry. The
\* background sweep merges an index's pending vectors: it lists the indexes,
\* may wait its turn on the worker, then takes the index's cache from the
\* registry, making one if there is none. A drop removes the index from the
\* definition, publishes that, and only then evicts the index's cache.
\*
\* So a sweep that listed an index before it was dropped can make its cache
\* after the drop evicted it. Index ids are never reused, so nothing ever asks
\* for that cache again: it stays, with whatever the merge loads into it.
\*
\* Who acts:
\*   * one sweep: it makes the cache, then looks whether the definition still
\*     has the index, and evicts what it made if not;
\*   * one drop: it publishes the definition without the index, then evicts.
\*
\* What must never happen:
\*   * once both are done, the dropped index has a cache
\*     (INV_NoCacheAfterDrop).
\*
\* The guard the Rust code keeps, as Look:
\*   * "after": the sweep looks at the definition after making the cache
\*     (rebuild_task.rs `DB::rebuild_due_vector_indexes`, `DB::holds_index`);
\*     the drop published before it evicted, so one of the two sees the
\*     other;
\*   * "before": it looks first, and the drop can run between the look and
\*     the cache being made;
\*   * "never": it does not look.
\*
\* Rust anchors: `crates/database/db/src/index/vector/rebuild_task.rs`;
\* `engine/diskann/reclamation.rs` `CodeCaches::get`, `CodeCaches::evict`.

\* Look: when the sweep looks at the definition.
CONSTANTS Look

\* defined: whether the published definition has the index.
\* cached: whether the registry holds a cache for it.
\* sweep: where the sweep is: "listed", "looked" (the "before" guard only),
\*   "made", or "done".
\* drop: where the drop is: "idle", "published" or "done".
VARIABLES defined, cached, sweep, drop

\* Every variable, for stuttering steps.
vars == <<defined, cached, sweep, drop>>

\* The sweep has listed the index, which has no cache yet, and no drop ran.
Init ==
    /\ defined = TRUE
    /\ cached = FALSE
    /\ sweep = "listed"
    /\ drop = "idle"

\* The "before" guard: the sweep looks, and gives up if the index is gone.
LookFirst ==
    /\ Look = "before"
    /\ sweep = "listed"
    /\ sweep' = IF defined THEN "looked" ELSE "done"
    /\ UNCHANGED <<defined, cached, drop>>

\* The sweep takes the index's cache, making it.
Make ==
    /\ sweep = IF Look = "before" THEN "looked" ELSE "listed"
    /\ cached' = TRUE
    /\ sweep' = IF Look = "after" THEN "made" ELSE "done"
    /\ UNCHANGED <<defined, drop>>

\* The "after" guard: the sweep looks, and evicts its cache if the index is
\* gone.
LookAfter ==
    /\ sweep = "made"
    /\ cached' = (cached /\ defined)
    /\ sweep' = "done"
    /\ UNCHANGED <<defined, drop>>

\* The drop publishes the definition without the index.
Publish ==
    /\ drop = "idle"
    /\ defined' = FALSE
    /\ drop' = "published"
    /\ UNCHANGED <<cached, sweep>>

\* The drop then evicts the cache, if there is one.
Evict ==
    /\ drop = "published"
    /\ cached' = FALSE
    /\ drop' = "done"
    /\ UNCHANGED <<defined, sweep>>

\* Both finished: nothing else happens.
Done ==
    /\ sweep = "done"
    /\ drop = "done"
    /\ UNCHANGED vars

\* The sweep and the drop take steps in any order.
Next == LookFirst \/ Make \/ LookAfter \/ Publish \/ Evict \/ Done

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Promise: once the sweep and the drop are done, the dropped index has no
\* cache.
INV_NoCacheAfterDrop == sweep = "done" /\ drop = "done" => ~cached
====
