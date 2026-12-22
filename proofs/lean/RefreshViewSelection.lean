/-!
A refresh selects a view definition, builds against the active schemas bound to
registered names, then fences publication. A displaced active sibling cannot
supply the query schema, and the build runs before the fence so a query error
is reported instead of being masked by a version-not-found error.

Rust: crates/database/db/src/view/paged.rs DB::view_output,
DB::switch_builds; crates/database/db/src/view/builds.rs DB::run_view_builds.
-/
namespace RefreshViewSelection

-- Whether a refresh still owns the registered definition.
def owns (selected registered : String) : Bool := selected == registered

-- Which schema the query sees: the registered-name filter decides, not a
-- displaced active sibling's own flag. Without the filter the displaced
-- active schema is used and the missing field is never seen as missing.
def queryResult (filterRegistered fieldInRegistered : Bool) : String :=
  if filterRegistered then (if fieldInRegistered then "ok" else "missing")
  else "ok"

-- Report order: build against the selected definition first, then check ownership.
def report (buildFirst : Bool) (owner fieldInRegistered : Bool) : String :=
  if buildFirst then
    if fieldInRegistered then (if owner then "ok" else "version") else "query"
  else if !owner then "version" else if fieldInRegistered then "ok" else "query"

-- A displaced query whose registered schema lacks the field reports the query error.
theorem displaced_reports_query_error (fieldInRegistered : Bool)
    (missing : fieldInRegistered = false) :
    report true false fieldInRegistered = "query" := by
  simp [report, missing]

-- Without build-first, a retired owner masks the query error with version-not-found.
theorem fence_first_masks_query_error (fieldInRegistered : Bool) :
    report false false fieldInRegistered = "version" := by
  rfl

theorem unfiltered_cannot_reproduce_missing_field (fieldInRegistered : Bool) :
    queryResult false fieldInRegistered = "ok" := by
  rfl

theorem filtered_reports_missing_field (fieldInRegistered : Bool)
    (missing : fieldInRegistered = false) :
    queryResult true fieldInRegistered = "missing" := by
  simp [queryResult, missing]

-- A successful build with a retired owner is rejected at the fence.
theorem retired_success_is_fenced (owner : Bool) (retired : owner = false) :
    report true owner true = "version" := by
  simp [report, retired]

-- A current owner with an available field publishes.
theorem current_success_publishes (owner : Bool) (current : owner = true) :
    report true owner true = "ok" := by
  simp [report, current]

end RefreshViewSelection
