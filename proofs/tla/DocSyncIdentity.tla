------------------------- MODULE DocSyncIdentity -------------------------
\* A reply contains a held head and an unrelated missing head, plus a next page.
\* The held head can need blocks or suffer a metadata read failure. Neither
\* case may lose stable identity or suppress the other head and continuation,
\* and a held head whose lookup failed is retried rather than dropped.
\* Rust: event_handler/doc_sync.rs handle_doc_sync_reply, dag_context.rs
\* resolve_collection_from_block, dag_fetcher.rs emit_dag_ready, and
\* db/src/merge/head_provider.rs collection_id_for_version.
\* The resolver decodes once and installs stable metadata or a raw merge hint.
EXTENDS Naturals
\* Each RED configuration plants one failure in the corresponding guard.
CONSTANT Bypass
\* These are per-head metadata, completion path, and reply progress witnesses.
VARIABLES version, incomplete, cached, failed, phase, identity, explicit, fetched, paged, diskRead, retried
\* An empty key and a cache hit never require durable metadata I/O.
NeedsRead == version /= "" /\ ~cached
\* A disk failure affects a head only if it actually needs a disk read.
LookupFailed == failed /\ NeedsRead
\* Both Users versions, another collection, and non-definitions are represented.
Stable(v) == CASE v \in {"users-v1", "users-v2"} -> "users"
                 [] v = "orders-v1" -> "orders"
                 [] OTHER -> v \* An unknown version remains a merge hint, never a stable grant.
\* Start before resolving any head, with no unrelated work yet dispatched.
Init == /\ version \in {"users-v1", "users-v2", "orders-v1", "", "placeholder"}
        /\ incomplete \in BOOLEAN \* Either completion path can supply the root.
        /\ cached \in BOOLEAN \* Both cached and durable definitions are covered.
        /\ failed \in BOOLEAN \* The read may fail for this head alone.
        /\ phase = "pending" \* No merge has been delivered.
        /\ identity = "" /\ explicit = FALSE \* No identity is guessed.
        /\ fetched = FALSE /\ paged = FALSE \* Later work still needs dispatch.
        /\ diskRead = FALSE \* The read budget starts untouched.
        /\ retried = FALSE \* No head has been handed back for a retry.
\* Resolve once before delivery, on either the local or fetched-DAG path.
Resolve == /\ phase = "pending"
           /\ diskRead' = (NeedsRead \/ (version = "" /\ Bypass = "empty")
                                             \/ (cached /\ Bypass = "cache"))
           /\ identity' = IF LookupFailed THEN "" ELSE
                IF incomplete /\ Bypass = "fetch" THEN version ELSE
                IF version = "placeholder" /\ Bypass = "placeholder" THEN "orphan"
                ELSE Stable(version)
           /\ explicit' = (~LookupFailed /\ IF Bypass = "grant" THEN version = "users"
                                                       ELSE Stable(version) = "users")
           /\ phase' = "resolved" \* A failed head is withheld, not delivered.
           \* A withheld head goes back to the DAG fetcher, which retries the lookup.
           /\ retried' = (LookupFailed /\ Bypass /= "drop")
           /\ UNCHANGED <<version, incomplete, cached, failed, fetched, paged>>
\* Work for other heads and the next page is independent of this head's read.
Continue == /\ phase = "resolved"
            /\ fetched' = ~(LookupFailed /\ Bypass = "isolation")
            /\ paged' = ~(LookupFailed /\ Bypass = "isolation")
            /\ phase' = "done" \* All reply scheduling has been considered.
            /\ UNCHANGED <<version, incomplete, cached, failed, identity, explicit, diskRead, retried>>
\* A completed reply can remain idle without being a protocol deadlock.
Idle == /\ phase = "done"
        /\ UNCHANGED <<version,incomplete,cached,failed,phase,identity,explicit,fetched,paged,diskRead,retried>>
\* Stuttering allows waiting without changing the safety contract.
Spec == Init /\ [][Resolve \/ Continue \/ Idle]_<<version,incomplete,cached,failed,phase,identity,explicit,fetched,paged,diskRead,retried>>
\* Delivered known definitions always carry their stable identity.
Identity == phase /= "pending" /\ ~LookupFailed => identity = Stable(version)
\* The existing grant snapshot is consulted using stable collection identity.
Classification == phase /= "pending" => explicit = (~LookupFailed /\ Stable(version) = "users")
\* A failed lookup cannot suppress unrelated head fetch or reply paging.
Isolation == phase = "done" => fetched /\ paged
\* Metadata I/O is permitted only for nonempty versions absent from cache.
ReadBudget == phase /= "pending" => diskRead = NeedsRead
\* A head whose lookup failed is never silently dropped: it is retried.
Retained == phase /= "pending" => (LookupFailed => retried)
=============================================================================
