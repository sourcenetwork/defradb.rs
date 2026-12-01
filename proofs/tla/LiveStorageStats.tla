-------------------------- MODULE LiveStorageStats --------------------------
\* A writer may commit while an operator reads the report. The report takes
\* its schema and data counts from the same committed revision. A caller who
\* lacks permission in the selected revision must never enter the scan.
\* The write may revoke the caller’s permission.
\* Rust owners: crates/surfaces/http/src/handlers/storage_stats.rs get;
\* crates/database/db/src/database/storage_stats.rs storage_stats_as, collect.
EXTENDS Naturals

\* The test configuration can break authorization or the snapshot boundary.
CONSTANT Bug
\* The committed revision, report progress, and revisions read by its passes.
VARIABLES current, stage, allowed, revokes, snapshot, catalog, data
\* All of the values whose changes the model tracks.
vars == <<current, stage, allowed, revokes, snapshot, catalog, data>>

\* Start with revision zero and no scan. Check both kinds of caller.
Init ==
    /\ current = 0
    /\ stage = "ready"
    /\ allowed \in BOOLEAN
    /\ revokes \in BOOLEAN
    /\ snapshot = 0
    /\ catalog = 0
    /\ data = 0

\* One write suffices to expose a report that mixes two revisions.
Commit ==
    /\ current = 0
    /\ current' = 1
    /\ UNCHANGED <<stage, allowed, revokes, snapshot, catalog, data>>

\* A request opens a committed snapshot and keeps its revision.
Open ==
    /\ stage = "ready"
    /\ stage' = "open"
    /\ snapshot' = current
    /\ UNCHANGED <<current, allowed, revokes, catalog, data>>

\* A caller's initial grant survives an ordinary write. A revocation
\* removes it starting at revision one.
Permitted(revision) == allowed /\ (revision = 0 \/ ~revokes)

\* Check permission at the report's revision before scanning the catalog.
\* The stale-grant bug uses the permission from before a revocation.
Scan ==
    /\ stage = "open"
    /\ Bug = "authorize" \/ Permitted(IF Bug = "staleGrant" THEN 0 ELSE snapshot)
    /\ stage' = "scan"
    /\ catalog' = snapshot
    /\ UNCHANGED <<current, allowed, revokes, snapshot, data>>

\* The scan reads data from the snapshot selected at open.
Finish ==
    /\ stage = "scan"
    /\ stage' = "done"
    /\ data' = IF Bug = "snapshot" THEN current ELSE snapshot
    /\ UNCHANGED <<current, allowed, revokes, snapshot, catalog>>

\* A write, the start of a request, or its completion can happen next.
Next == Commit \/ Open \/ Scan \/ Finish
\* Allow the system to wait without changing any values.
Spec == Init /\ [][Next]_vars

\* A scan requires permission in the snapshot it reads.
Authorized == stage \in {"scan", "done"} => Permitted(snapshot)
\* Both parts of a finished report come from the same revision.
OneSnapshot == stage = "done" => catalog = data
=============================================================================
