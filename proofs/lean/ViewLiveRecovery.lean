/-! Recovering a landed live view reloads its catalog even without an action.
Rust: txn/registry/views.rs add_view_collections standalone outcome branch. -/
namespace ViewLiveRecovery
-- A successful reload publishes; an error must be reported instead.
def published (reloadFailed : Bool) : Bool := !reloadFailed
-- Healthy storage makes the landed view visible again.
theorem successful_reload_publishes : published false = true := by
  -- The success branch publishes the catalog.
  rfl
-- A catalog not published by recovery necessarily had a reload failure.
theorem unpublished_requires_failure (failed : Bool)
    (hidden : published failed = false) : failed = true := by
  -- The only hidden branch is a failed reload.
  cases failed <;> simp_all [published]
end ViewLiveRecovery
