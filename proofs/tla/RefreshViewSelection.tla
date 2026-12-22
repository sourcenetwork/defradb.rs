---- MODULE RefreshViewSelection ----
\* A view refresh selects a definition, builds its cache, then fences
\* publication. A patch can displace the selected active sibling: the
\* registered name now names another version. Only versions bound to a
\* registered name may supply the query schema, and a displaced refresh builds
\* against its selected definition before the ownership fence so a query error
\* is reported as itself instead of being masked by a version-not-found error.
\* Rust: crates/database/db/src/view/paged.rs DB::view_output,
\* DB::switch_builds; crates/database/db/src/view/builds.rs DB::run_view_builds.
CONSTANTS FilterRegistered, BuildBeforeFence
\* Each switch removes one guard that keeps the error and schema correct.
VARIABLES selected, registered, fieldInRegistered, query, error
\* selected/registered name a version; fieldInRegistered says the registered
\* schema declares the field the displaced selection asks for. query is the
\* build result and error the reported outcome.
vars == <<selected, registered, fieldInRegistered, query, error>>
\* Start with a selected old version and an arbitrary registered binding.
Init ==
  /\ selected = "old"
  /\ registered \in {"old", "new"}
  /\ fieldInRegistered \in BOOLEAN
  /\ query = "none" /\ error = "none"
\* Build the cache. The registered-name filter decides whether the displaced
\* active sibling supplies the schema; without it the selected sibling wins.
Build ==
  /\ query = "none"
  /\ query' =
       IF FilterRegistered
       THEN (IF fieldInRegistered THEN "ok" ELSE "missing")
       ELSE "ok"
  /\ UNCHANGED <<selected, registered, fieldInRegistered, error>>
\* Fence publication after the build. A built query's own error is reported
\* first; otherwise a selected version that no longer owns the registered name
\* cannot publish even when its query succeeded.
Fence ==
  /\ query /= "none"
  /\ error' = IF query = "missing" THEN "query"
              ELSE IF registered /= selected THEN "version"
              ELSE "ok"
  /\ UNCHANGED <<selected, registered, fieldInRegistered, query>>
\* A broken fence-first path rejects before running the query, hiding a query
\* error from the caller.
FenceFirst ==
  /\ BuildBeforeFence = FALSE
  /\ query = "none" /\ error = "none"
  /\ (registered /= selected \/ query = "missing")
  /\ error' = IF registered /= selected THEN "version" ELSE "query"
  /\ query' = "skipped"
  /\ UNCHANGED <<selected, registered, fieldInRegistered>>
Next == Build \/ Fence \/ FenceFirst
Spec == Init /\ [][Next]_vars
\* A displaced refresh whose registered schema lacks the selected field reports
\* the query error itself.
INV_DisplacedQueryError ==
  (registered /= selected /\ fieldInRegistered = FALSE /\ error /= "none")
  => error = "query"
\* A refresh publishes only while it still owns the registered definition.
INV_PublishNeedsOwnership ==
  error = "ok" => registered = selected
\* A retired refresh never reports success.
INV_NoRetiredSuccess ==
  registered /= selected => error /= "ok"
====
